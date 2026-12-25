// SPDX-License-Identifier: MIT
// Does what a large Direct3D 12 game does to a driver, and checks the results:
// - compiles many different pipelines on all threads while drawing goes on
// - keeps many GiB of upload heaps mapped and streams a file into them
// - moves the data on a copy queue and checks every word on a compute queue
// - records command lists on many threads, copying descriptors for each draw
// Usage: stress12.exe SECONDS UPLOAD_GIB VIDEO_GIB PIPELINES THREADS [late-signal]
#include <initguid.h>
#include <d3d12.h>
#include <d3dcompiler.h>
#include <dxgi1_6.h>
#include <algorithm>
#include <atomic>
#include <cstdio>
#include <cstdlib>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

typedef UINT64 u64;
static const u64 MIB = 1 << 20, HEAP = 256 * MIB, BLOCK = 4 * MIB, FILE_BLOCKS = 256;
static const UINT WIDTH = 2560, HEIGHT = 1440, BUFFERS = 3, DRAWS = 400;
static ID3D12Device *device;

static void check(HRESULT result, const char *what) {
   if (SUCCEEDED(result)) return;
   printf("FAIL: %s: 0x%08lx, device 0x%08lx\n", what, result, device ? device->GetDeviceRemovedReason() : 0);
   fflush(stdout);
   TerminateProcess(GetCurrentProcess(), 1);
}
#define TRY(call) check(call, #call)
static double seconds() {
   static LARGE_INTEGER frequency = [] { LARGE_INTEGER f; QueryPerformanceFrequency(&f); return f; }();
   LARGE_INTEGER now;
   QueryPerformanceCounter(&now);
   return double(now.QuadPart) / frequency.QuadPart;
}

// The data has a value for each block and word that the shader can compute too.
static UINT word(UINT block, UINT i) { UINT x = (block * 1048576 + i) * 2654435761u; return x ^ (x >> 15); }
static const char check_shader[] =
   "cbuffer C : register(b0) { uint block; uint slot; };\n"
   "ByteAddressBuffer data : register(t0); RWByteAddressBuffer result : register(u0);\n"
   "[numthreads(256, 1, 1)] void main(uint3 id : SV_DispatchThreadID) {\n"
   "  uint x = (block * 1048576 + id.x) * 2654435761u; x ^= x >> 15; uint old;\n"
   "  result.InterlockedAdd(slot * 8, data.Load(id.x * 4) != x ? 1 : 0, old);\n"
   "  result.InterlockedAdd(slot * 8 + 4, 1, old); }\n";
static const char draw_shader[] =
   "cbuffer C : register(b0) { uint n; }; Buffer<float4> t[4] : register(t0);\n"
   "struct V { float4 p : SV_Position; float2 uv : UV; };\n"
   "V vs(uint i : SV_VertexID) { V v; float2 c = float2(n % 40, n / 40 % 23) / float2(20, 11.5) - 1; v.uv = float2(i & 1, i >> 1);\n"
   "  v.p = float4(c + v.uv * 0.01, 0.5, 1); return v; }\n"
   "float4 ps(V v) : SV_Target { float4 c = t[0][n % 64]; float2 z = v.uv * SEED;\n"
   "  [unroll] for (int i = 0; i < 24; i++) { z = float2(z.x * z.x - z.y * z.y, 2 * z.x * z.y) + v.uv * (i + SEED); z = frac(z + sin(z.yx * SEED));\n"
   "    if (z.x > 0.5) c += t[i & 3][i] * z.y; else c -= cos(z.x * i); } return frac(c * 0.1) + float4(v.uv, 0, 1); }\n";

static ID3DBlob *compile(const char *source, const char *entry, const char *target, const char *seed) {
   D3D_SHADER_MACRO macros[] = { { "SEED", seed }, {} };
   ID3DBlob *code = nullptr, *errors = nullptr;
   HRESULT result = D3DCompile(source, strlen(source), nullptr, macros, nullptr, entry, target, D3DCOMPILE_OPTIMIZATION_LEVEL1, 0, &code, &errors);
   if (FAILED(result) && errors) printf("%s\n", (const char *)errors->GetBufferPointer());
   check(result, entry);
   return code;
}

struct Fence {
   ID3D12Fence *fence;
   std::atomic<u64> value{ 0 };
   Fence() { TRY(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence))); }
   void wait(u64 target, const char *who) {
      if (fence->GetCompletedValue() >= target) return;
      HANDLE event = CreateEventA(nullptr, FALSE, FALSE, nullptr);
      TRY(fence->SetEventOnCompletion(target, event));
      if (WaitForSingleObject(event, 30000) != WAIT_OBJECT_0) {
         printf("%s: value %llu of %llu after 30 s\n", who, (unsigned long long)fence->GetCompletedValue(), (unsigned long long)target);
         check(E_FAIL, "waiting for the GPU");
      }
      CloseHandle(event);
      check(device->GetDeviceRemovedReason(), who);
   }
};

static ID3D12Resource *buffer(D3D12_HEAP_TYPE heap, u64 size, D3D12_RESOURCE_STATES state, D3D12_RESOURCE_FLAGS flags = D3D12_RESOURCE_FLAG_NONE) {
   D3D12_HEAP_PROPERTIES properties = {};
   properties.Type = heap;
   D3D12_RESOURCE_DESC desc = {};
   desc.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER; desc.Width = size; desc.Height = 1; desc.DepthOrArraySize = 1; desc.MipLevels = 1;
   desc.SampleDesc.Count = 1; desc.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR; desc.Flags = flags;
   ID3D12Resource *resource;
   TRY(device->CreateCommittedResource(&properties, D3D12_HEAP_FLAG_NONE, &desc, state, nullptr, IID_PPV_ARGS(&resource)));
   return resource;
}
static ID3D12CommandQueue *make_queue(D3D12_COMMAND_LIST_TYPE type) {
   D3D12_COMMAND_QUEUE_DESC desc = {};
   desc.Type = type;
   ID3D12CommandQueue *queue;
   TRY(device->CreateCommandQueue(&desc, IID_PPV_ARGS(&queue)));
   return queue;
}
static ID3D12RootSignature *make_root(const D3D12_ROOT_PARAMETER *parameters, UINT count) {
   D3D12_ROOT_SIGNATURE_DESC desc = { count, parameters };
   ID3DBlob *blob, *errors;
   TRY(D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &blob, &errors));
   ID3D12RootSignature *root;
   TRY(device->CreateRootSignature(0, blob->GetBufferPointer(), blob->GetBufferSize(), IID_PPV_ARGS(&root)));
   return root;
}
struct Commands {
   ID3D12CommandAllocator *allocator;
   ID3D12GraphicsCommandList *list;
   Commands(D3D12_COMMAND_LIST_TYPE type = D3D12_COMMAND_LIST_TYPE_DIRECT) {
      TRY(device->CreateCommandAllocator(type, IID_PPV_ARGS(&allocator)));
      TRY(device->CreateCommandList(0, type, allocator, nullptr, IID_PPV_ARGS(&list)));
      TRY(list->Close());
   }
   void begin() { TRY(allocator->Reset()); TRY(list->Reset(allocator, nullptr)); }
   void run(ID3D12CommandQueue *queue) { TRY(list->Close()); ID3D12CommandList *lists[] = { list }; queue->ExecuteCommandLists(1, lists); }
};

static std::atomic<bool> stop{ false };
static std::atomic<u64> streamed{ 0 }, bad_words{ 0 }, bad_reads{ 0 };

static const char *path = "C:\\games\\stress.bin";
static void make_file() {
   WIN32_FILE_ATTRIBUTE_DATA data;
   if (GetFileAttributesExA(path, GetFileExInfoStandard, &data) && (u64(data.nFileSizeHigh) << 32 | data.nFileSizeLow) == FILE_BLOCKS * BLOCK) return;
   HANDLE file = CreateFileA(path, GENERIC_WRITE, 0, nullptr, CREATE_ALWAYS, 0, nullptr);
   std::vector<UINT> block(BLOCK / 4);
   for (UINT b = 0; b < FILE_BLOCKS; b++) {
      for (UINT i = 0; i < BLOCK / 4; i++) block[i] = word(b, i);
      DWORD written;
      if (!WriteFile(file, block.data(), BLOCK, &written, nullptr) || written != BLOCK) check(E_FAIL, "writing the file");
   }
   CloseHandle(file);
}

struct Streamer {
   static const UINT DEPTH = 6;
   std::vector<char *> slots;           // 4 MiB each, in mapped upload heaps
   std::vector<ID3D12Resource *> uploads, videos;
   void run(int seed, ID3D12CommandQueue *copy, ID3D12CommandQueue *compute, Fence &copied, std::mutex &lock) {
      D3D12_ROOT_PARAMETER parameters[3] = {};
      parameters[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS; parameters[0].Constants.Num32BitValues = 2;
      parameters[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_SRV; parameters[2].ParameterType = D3D12_ROOT_PARAMETER_TYPE_UAV;
      ID3D12RootSignature *root = make_root(parameters, 3);
      ID3DBlob *code = compile(check_shader, "main", "cs_5_1", "1");
      D3D12_COMPUTE_PIPELINE_STATE_DESC desc = {};
      desc.pRootSignature = root; desc.CS = { code->GetBufferPointer(), code->GetBufferSize() };
      ID3D12PipelineState *pipeline;
      TRY(device->CreateComputePipelineState(&desc, IID_PPV_ARGS(&pipeline)));
      ID3D12Resource *result = buffer(D3D12_HEAP_TYPE_DEFAULT, 4096, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
      ID3D12Resource *readback = buffer(D3D12_HEAP_TYPE_READBACK, 4096, D3D12_RESOURCE_STATE_COPY_DEST);
      ID3D12Resource *zero = buffer(D3D12_HEAP_TYPE_UPLOAD, 4096, D3D12_RESOURCE_STATE_GENERIC_READ);
      volatile UINT *answers; void *zeros;
      TRY(readback->Map(0, nullptr, (void **)&answers));
      TRY(zero->Map(0, nullptr, &zeros)); memset(zeros, 0, 4096);
      Fence checked;
      u64 pending[DEPTH] = {};
      std::vector<Commands> copies, checks;
      for (UINT i = 0; i < DEPTH; i++) { copies.emplace_back(D3D12_COMMAND_LIST_TYPE_COPY); checks.emplace_back(D3D12_COMMAND_LIST_TYPE_COMPUTE); }
      // Every other thread bypasses Windows' cache: the disk writes straight into the mapping.
      const DWORD flags = seed % 2 ? FILE_FLAG_NO_BUFFERING : 0;
      HANDLE file = CreateFileA(path, GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING, flags, nullptr);
      if (file == INVALID_HANDLE_VALUE) check(HRESULT_FROM_WIN32(GetLastError()), "opening the file");
      const size_t mine = slots.size() / 2, video_mine = videos.size() * (HEAP / BLOCK) / 2;
      UINT random = seed * 7919 + 1;
      for (u64 n = 0;; n++) {
         const UINT i = n % DEPTH;
         if (pending[i]) {
            checked.wait(pending[i], "compute queue");
            if (answers[i * 2 + 1] != BLOCK / 4) check(E_FAIL, "the check did not run");
            bad_words += answers[i * 2]; streamed += BLOCK; pending[i] = 0;
         }
         if (stop) { bool idle = true; for (u64 p : pending) idle &= !p; if (idle) break; continue; }
         random = random * 1664525 + 1013904223;
         const UINT block = (random >> 8) % FILE_BLOCKS;
         const size_t slot = (n % mine) + (seed % 2 ? mine : 0), video = (n * 37 % video_mine) + (seed % 2 ? video_mine : 0);
         OVERLAPPED at = {}; DWORD got = 0;
         at.Offset = DWORD(block * BLOCK); at.OffsetHigh = DWORD(block * BLOCK >> 32);
         if (!ReadFile(file, slots[slot], BLOCK, &got, &at) || got != BLOCK) {
            if (!bad_reads++) printf("ReadFile into a mapped heap: error %lu, %lu bytes, flags 0x%lx\n", GetLastError(), got, flags);
            for (UINT k = 0; k < BLOCK / 4; k++) ((UINT *)slots[slot])[k] = word(block, k);
         }
         ID3D12Resource *to = videos[video / (HEAP / BLOCK)];
         const u64 to_offset = video % (HEAP / BLOCK) * BLOCK;
         Commands &c = copies[i], &k = checks[i];
         c.begin(); c.list->CopyBufferRegion(to, to_offset, uploads[slot / (HEAP / BLOCK)], slot % (HEAP / BLOCK) * BLOCK, BLOCK);
         k.begin();
         const D3D12_RESOURCE_STATES write = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
         auto barrier = [&](D3D12_RESOURCE_STATES a, D3D12_RESOURCE_STATES b) {
            D3D12_RESOURCE_BARRIER t = {}; t.Transition = { result, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, a, b }; k.list->ResourceBarrier(1, &t); };
         k.list->CopyBufferRegion(result, i * 8, zero, 0, 8);
         barrier(D3D12_RESOURCE_STATE_COPY_DEST, write);
         k.list->SetComputeRootSignature(root); k.list->SetPipelineState(pipeline);
         UINT constants[] = { block, i };
         k.list->SetComputeRoot32BitConstants(0, 2, constants, 0);
         k.list->SetComputeRootShaderResourceView(1, to->GetGPUVirtualAddress() + to_offset);
         k.list->SetComputeRootUnorderedAccessView(2, result->GetGPUVirtualAddress());
         k.list->Dispatch(BLOCK / 4 / 256, 1, 1);
         barrier(write, D3D12_RESOURCE_STATE_COPY_SOURCE);
         k.list->CopyBufferRegion(readback, i * 8, result, i * 8, 8);
         std::lock_guard<std::mutex> hold(lock);
         c.run(copy);
         const u64 value = ++copied.value;
         TRY(copy->Signal(copied.fence, value));
         TRY(compute->Wait(copied.fence, value));
         k.run(compute);
         pending[i] = ++checked.value;
         TRY(compute->Signal(checked.fence, pending[i]));
      }
      CloseHandle(file);
   }
};

// Work that waits for a signal the program gives only seconds later is legal.
static void late_signal(ID3D12CommandQueue *direct, ID3D12CommandQueue *compute) {
   Fence gate, after, other;
   Commands waiting(D3D12_COMMAND_LIST_TYPE_COMPUTE), work;
   waiting.begin(); work.begin();
   TRY(compute->Wait(gate.fence, 1));
   waiting.run(compute);
   TRY(compute->Signal(after.fence, 1));
   work.run(direct);
   TRY(direct->Signal(other.fence, 1));
   const double start = seconds();
   other.wait(1, "direct queue beside a waiting one");
   printf("Other queue done after %.1f ms\n", (seconds() - start) * 1000);
   Sleep(5000);
   TRY(direct->Signal(gate.fence, 1));
   after.wait(1, "compute queue after a late signal");
   printf("PASS: signal given 5 s late\n");
}

int main(int argc, char **argv) {
   setvbuf(stdout, nullptr, _IONBF, 0);
   if (argc < 6) return 2;
   const double run_time = atof(argv[1]);
   const u64 upload_heaps = u64(atof(argv[2]) * 4), video_heaps = u64(atof(argv[3]) * 4);
   const int pipelines_wanted = atoi(argv[4]), threads = atoi(argv[5]);

   IDXGIFactory4 *factory;
   IDXGIAdapter1 *adapter;
   TRY(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory)));
   TRY(factory->EnumAdapters1(0, &adapter));
   TRY(D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_12_0, IID_PPV_ARGS(&device)));
   ID3D12CommandQueue *direct = make_queue(D3D12_COMMAND_LIST_TYPE_DIRECT), *compute = make_queue(D3D12_COMMAND_LIST_TYPE_COMPUTE);
   ID3D12CommandQueue *copy = make_queue(D3D12_COMMAND_LIST_TYPE_COPY);
   if (argc > 6) { late_signal(direct, compute); return 0; }

   WNDCLASSA type = {};
   type.lpfnWndProc = DefWindowProcA; type.hInstance = GetModuleHandleA(nullptr); type.lpszClassName = "selene-stress";
   RegisterClassA(&type);
   HWND window = CreateWindowA("selene-stress", "stress12", WS_POPUP | WS_VISIBLE, 0, 0, WIDTH, HEIGHT, nullptr, nullptr, type.hInstance, nullptr);

   // Pipelines: different shaders, so no cache helps.
   D3D12_DESCRIPTOR_RANGE range = { D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 4, 0, 0, 0 };
   D3D12_ROOT_PARAMETER parameters[2] = {};
   parameters[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS; parameters[0].Constants.Num32BitValues = 1;
   parameters[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE; parameters[1].DescriptorTable = { 1, &range };
   ID3D12RootSignature *root = make_root(parameters, 2);
   ID3DBlob *vs = compile(draw_shader, "vs", "vs_5_1", "1");
   std::vector<ID3DBlob *> shaders(pipelines_wanted);
   std::vector<std::atomic<ID3D12PipelineState *>> pipelines(pipelines_wanted);
   const UINT session = GetTickCount();
   double start = seconds();
   auto parallel = [&](auto each) {
      std::atomic<int> next{ 0 };
      std::vector<std::thread> workers;
      for (int t = 0; t < threads; t++) workers.emplace_back([&] { for (int i; (i = next++) < pipelines_wanted;) each(i); });
      for (auto &worker : workers) worker.join();
   };
   parallel([&](int i) { char seed[32]; snprintf(seed, sizeof(seed), "%u.%04u", session % 100000 + 1, i); shaders[i] = compile(draw_shader, "ps", "ps_5_1", seed); });
   printf("%d shaders translated in %.1f s (Microsoft's compiler, guest only)\n", pipelines_wanted, seconds() - start);
   auto make_pipeline = [&](int i) {
      D3D12_GRAPHICS_PIPELINE_STATE_DESC desc = {};
      desc.pRootSignature = root;
      desc.VS = { vs->GetBufferPointer(), vs->GetBufferSize() }; desc.PS = { shaders[i]->GetBufferPointer(), shaders[i]->GetBufferSize() };
      desc.BlendState.RenderTarget[0].RenderTargetWriteMask = 15; desc.SampleMask = ~0u; desc.SampleDesc.Count = 1;
      desc.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID; desc.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
      desc.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE; desc.NumRenderTargets = 1; desc.RTVFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
      ID3D12PipelineState *pipeline;
      TRY(device->CreateGraphicsPipelineState(&desc, IID_PPV_ARGS(&pipeline)));
      pipelines[i] = pipeline;
   };
   make_pipeline(0);

   // Memory.
   start = seconds();
   Streamer streamer;
   for (u64 i = 0; i < upload_heaps; i++) {
      char *data;
      ID3D12Resource *heap = buffer(D3D12_HEAP_TYPE_UPLOAD, HEAP, D3D12_RESOURCE_STATE_GENERIC_READ);
      check(heap->Map(0, nullptr, (void **)&data), "mapping an upload heap");
      streamer.uploads.push_back(heap);
      for (u64 at = 0; at < HEAP; at += BLOCK) { streamer.slots.push_back(data + at); *(UINT *)(data + at) = 1; }
   }
   for (u64 i = 0; i < video_heaps; i++) streamer.videos.push_back(buffer(D3D12_HEAP_TYPE_DEFAULT, HEAP, D3D12_RESOURCE_STATE_COMMON));
   printf("%.1f GiB of upload heaps mapped and %.1f GiB of video memory in %.1f s\n", upload_heaps / 4.0, video_heaps / 4.0, seconds() - start);
   make_file();

   DXGI_SWAP_CHAIN_DESC1 chain_desc = {};
   chain_desc.Width = WIDTH; chain_desc.Height = HEIGHT; chain_desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM; chain_desc.SampleDesc.Count = 1;
   chain_desc.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT; chain_desc.BufferCount = BUFFERS; chain_desc.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
   IDXGISwapChain1 *chain1; IDXGISwapChain3 *chain;
   TRY(factory->CreateSwapChainForHwnd(direct, window, &chain_desc, nullptr, nullptr, &chain1));
   TRY(chain1->QueryInterface(IID_PPV_ARGS(&chain)));
   ID3D12DescriptorHeap *targets, *source, *visible;
   D3D12_DESCRIPTOR_HEAP_DESC heap_desc = { D3D12_DESCRIPTOR_HEAP_TYPE_RTV, BUFFERS };
   TRY(device->CreateDescriptorHeap(&heap_desc, IID_PPV_ARGS(&targets)));
   heap_desc = { D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, 1024 };
   TRY(device->CreateDescriptorHeap(&heap_desc, IID_PPV_ARGS(&source)));
   heap_desc = { D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, BUFFERS * threads * DRAWS * 4, D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE };
   TRY(device->CreateDescriptorHeap(&heap_desc, IID_PPV_ARGS(&visible)));
   const UINT target_step = device->GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV);
   const UINT step = device->GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
   ID3D12Resource *colours = buffer(D3D12_HEAP_TYPE_UPLOAD, 1 << 20, D3D12_RESOURCE_STATE_GENERIC_READ), *back[BUFFERS];
   float *colour;
   TRY(colours->Map(0, nullptr, (void **)&colour));
   for (int i = 0; i < 1 << 18; i++) colour[i] = float(i * 7919 % 256) / 255;
   for (UINT i = 0; i < 1024; i++) {
      D3D12_SHADER_RESOURCE_VIEW_DESC view = {};
      view.Format = DXGI_FORMAT_R32G32B32A32_FLOAT; view.ViewDimension = D3D12_SRV_DIMENSION_BUFFER; view.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
      view.Buffer.FirstElement = i * 64; view.Buffer.NumElements = 64;
      D3D12_CPU_DESCRIPTOR_HANDLE handle = source->GetCPUDescriptorHandleForHeapStart(); handle.ptr += i * step;
      device->CreateShaderResourceView(colours, &view, handle);
   }
   for (UINT i = 0; i < BUFFERS; i++) {
      TRY(chain->GetBuffer(i, IID_PPV_ARGS(&back[i])));
      D3D12_CPU_DESCRIPTOR_HANDLE handle = targets->GetCPUDescriptorHandleForHeapStart(); handle.ptr += i * target_step;
      device->CreateRenderTargetView(back[i], nullptr, handle);
   }

   Fence copied, frames;
   std::mutex stream_lock;
   std::vector<std::thread> workers;
   if (upload_heaps && video_heaps)
      for (int t = 0; t < 2; t++) workers.emplace_back([&, t] { streamer.run(t, copy, compute, copied, stream_lock); });
   std::atomic<bool> compiled{ false };
   double compile_time = 0;
   std::thread compiler([&] { const double begin = seconds(); parallel([&](int i) {
      // Workers of real engines record too, which some drivers take into account.
      thread_local Commands *recorded = nullptr;
      if (!recorded) { recorded = new Commands; recorded->begin(); TRY(recorded->list->Close()); }
      if (i) make_pipeline(i); }); compile_time = seconds() - begin; compiled = true; });

   // Drawing threads, woken once per frame.
   std::vector<Commands> lists(BUFFERS * (threads + 2));
   std::vector<HANDLE> go(threads), done(threads);
   for (int t = 0; t < threads; t++) { go[t] = CreateEventA(nullptr, FALSE, FALSE, nullptr); done[t] = CreateEventA(nullptr, FALSE, FALSE, nullptr); }
   std::atomic<UINT> image{ 0 };
   std::atomic<bool> quit{ false };
   for (int t = 0; t < threads; t++) workers.emplace_back([&, t] {
      UINT random = t + 1;
      while (WaitForSingleObject(go[t], INFINITE) == WAIT_OBJECT_0 && !quit) {
         const UINT i = image;
         Commands &c = lists[i * (threads + 2) + t];
         c.begin();
         D3D12_CPU_DESCRIPTOR_HANDLE target = targets->GetCPUDescriptorHandleForHeapStart(); target.ptr += i * target_step;
         D3D12_VIEWPORT viewport = { 0, 0, float(WIDTH), float(HEIGHT), 0, 1 };
         D3D12_RECT scissor = { 0, 0, LONG(WIDTH), LONG(HEIGHT) };
         c.list->SetDescriptorHeaps(1, &visible); c.list->SetGraphicsRootSignature(root); c.list->OMSetRenderTargets(1, &target, FALSE, nullptr);
         c.list->RSSetViewports(1, &viewport); c.list->RSSetScissorRects(1, &scissor); c.list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
         for (UINT n = 0; n < DRAWS; n++) {
            random = random * 1664525 + 1013904223;
            const UINT at = ((i * threads + t) * DRAWS + n) * 4;
            for (UINT d = 0; d < 4; d++) {
               D3D12_CPU_DESCRIPTOR_HANDLE to = visible->GetCPUDescriptorHandleForHeapStart(), from = source->GetCPUDescriptorHandleForHeapStart();
               to.ptr += (at + d) * step; from.ptr += ((random >> 8) + d) % 1024 * step;
               device->CopyDescriptorsSimple(1, to, from, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
            }
            D3D12_GPU_DESCRIPTOR_HANDLE table = visible->GetGPUDescriptorHandleForHeapStart(); table.ptr += u64(at) * step;
            ID3D12PipelineState *pipeline = pipelines[(random >> 12) % pipelines_wanted];
            c.list->SetPipelineState(pipeline ? pipeline : pipelines[0].load());
            c.list->SetGraphicsRoot32BitConstant(0, t * DRAWS + n, 0);
            c.list->SetGraphicsRootDescriptorTable(1, table);
            c.list->DrawInstanced(4, 1, 0, 0);
         }
         TRY(c.list->Close());
         SetEvent(done[t]);
      }
   });

   u64 values[BUFFERS] = {};
   start = seconds();
   double previous = start, reported = start, worst = 0, worst_compiling = 0;
   u64 frame = 0, frames_reported = 0, streamed_reported = 0, frames_compiling = 0;
   bool told = false;
   for (MSG message; previous - start < run_time || !compiled; frame++) {
      while (PeekMessageA(&message, nullptr, 0, 0, PM_REMOVE)) DispatchMessageA(&message);
      const UINT i = chain->GetCurrentBackBufferIndex();
      frames.wait(values[i], "direct queue");
      image = i;
      for (int t = 0; t < threads; t++) SetEvent(go[t]);
      Commands &first = lists[i * (threads + 2) + threads], &last = lists[i * (threads + 2) + threads + 1];
      auto barrier = [&](Commands &c, D3D12_RESOURCE_STATES a, D3D12_RESOURCE_STATES b) {
         D3D12_RESOURCE_BARRIER t = {}; t.Transition = { back[i], D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, a, b }; c.list->ResourceBarrier(1, &t); };
      first.begin(); last.begin();
      barrier(first, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET);
      const float clear[] = { 0.1f, 0.1f, 0.1f, 1 };
      D3D12_CPU_DESCRIPTOR_HANDLE target = targets->GetCPUDescriptorHandleForHeapStart(); target.ptr += i * target_step;
      first.list->ClearRenderTargetView(target, clear, 0, nullptr);
      barrier(last, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_PRESENT);
      TRY(first.list->Close()); TRY(last.list->Close());
      WaitForMultipleObjects(threads, done.data(), TRUE, INFINITE);
      std::vector<ID3D12CommandList *> all = { first.list };
      for (int t = 0; t < threads; t++) all.push_back(lists[i * (threads + 2) + t].list);
      all.push_back(last.list);
      direct->ExecuteCommandLists(UINT(all.size()), all.data());
      TRY(chain->Present(0, 0));
      values[i] = ++frames.value;
      TRY(direct->Signal(frames.fence, values[i]));
      const double now = seconds();
      worst = std::max(worst, now - previous);
      if (!compiled) { worst_compiling = std::max(worst_compiling, now - previous); frames_compiling++; }
      else if (!told) {
         told = true;
         printf("%d pipelines created in %.1f s, %.1f fps meanwhile, longest frame %.0f ms\n", pipelines_wanted, compile_time, frames_compiling / (now - start), worst_compiling * 1000);
      }
      previous = now;
      if (now - reported >= 10) {
         printf("%4.0f s: %.0f fps, longest frame %.0f ms, %.0f MiB/s streamed and checked, %llu wrong words\n", now - start,
                (frame - frames_reported) / (now - reported), worst * 1000, (streamed - streamed_reported) / (now - reported) / MIB, (unsigned long long)bad_words.load());
         reported = now; frames_reported = frame; streamed_reported = streamed; worst = 0;
      }
   }
   stop = true; quit = true;
   for (HANDLE event : go) SetEvent(event);
   compiler.join();
   for (auto &worker : workers) worker.join();
   frames.wait(frames.value, "direct queue");
   check(device->GetDeviceRemovedReason(), "device");
   const bool good = !bad_words && !bad_reads;
   printf("%s: %llu frames, %.1f GiB checked, %llu wrong words, %llu failed reads\n", good ? "PASS" : "FAIL", (unsigned long long)frame,
          streamed / 1073741824.0, (unsigned long long)bad_words.load(), (unsigned long long)bad_reads.load());
   fflush(stdout);
   TerminateProcess(GetCurrentProcess(), good ? 0 : 1);
}
