// SPDX-License-Identifier: MIT
// A small Direct3D 12 program: prints what the driver offers, draws a turning
// triangle in a window and checks the colour of one pixel of every 60th frame.
// Usage: d3d12.exe [FRAMES] [SYNC_INTERVAL] [WIDTH HEIGHT]
#include <initguid.h>
#include <d3d12.h>
#include <d3dcompiler.h>
#include <dxgi1_6.h>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <vector>

static void check(HRESULT result, const char *what) {
   if (SUCCEEDED(result)) return;
   printf("FAIL: %s: 0x%08lx\n", what, result);
   fflush(stdout);
   ExitProcess(1);
}
#define TRY(call) check(call, #call)

static const char shader[] =
   "cbuffer C : register(b0) { float angle; };\n"
   "struct V { float4 p : SV_Position; float3 c : COLOR; };\n"
   "V vs(uint i : SV_VertexID) { float a = angle + i * 2.0943951; V v;\n"
   "  v.p = float4(0.8 * sin(a), 0.8 * cos(a), 0.5, 1); v.c = float3(i == 0, i == 1, i == 2); return v; }\n"
   "float4 ps(V v) : SV_Target { return float4(v.c, 1); }\n";

static LRESULT CALLBACK window_proc(HWND window, UINT message, WPARAM w, LPARAM l) {
   if (message == WM_DESTROY) PostQuitMessage(0);
   return DefWindowProcA(window, message, w, l);
}

static ID3DBlob *compile(const char *entry, const char *target) {
   ID3DBlob *code = nullptr, *errors = nullptr;
   HRESULT result = D3DCompile(shader, sizeof(shader) - 1, nullptr, nullptr, nullptr, entry, target, 0, 0, &code, &errors);
   if (errors) printf("%s\n", (const char *)errors->GetBufferPointer());
   check(result, entry);
   return code;
}

static void barrier(ID3D12GraphicsCommandList *list, ID3D12Resource *resource, D3D12_RESOURCE_STATES from, D3D12_RESOURCE_STATES to) {
   D3D12_RESOURCE_BARRIER b = {};
   b.Transition = { resource, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, from, to };
   list->ResourceBarrier(1, &b);
}

static void report(ID3D12Device *device) {
   D3D_FEATURE_LEVEL wanted[] = { D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_12_0, D3D_FEATURE_LEVEL_12_1, D3D_FEATURE_LEVEL_12_2 };
   D3D12_FEATURE_DATA_FEATURE_LEVELS levels = { 4, wanted, D3D_FEATURE_LEVEL_11_0 };
   TRY(device->CheckFeatureSupport(D3D12_FEATURE_FEATURE_LEVELS, &levels, sizeof(levels)));
   D3D12_FEATURE_DATA_SHADER_MODEL model = { (D3D_SHADER_MODEL)0x68 };
   while (FAILED(device->CheckFeatureSupport(D3D12_FEATURE_SHADER_MODEL, &model, sizeof(model))) && model.HighestShaderModel > 0x51)
      model.HighestShaderModel = (D3D_SHADER_MODEL)(model.HighestShaderModel - 1);
   D3D12_FEATURE_DATA_D3D12_OPTIONS options = {};
   D3D12_FEATURE_DATA_D3D12_OPTIONS5 options5 = {};
   D3D12_FEATURE_DATA_D3D12_OPTIONS7 options7 = {};
   D3D12_FEATURE_DATA_ARCHITECTURE1 architecture = {};
   device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, &options, sizeof(options));
   device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS5, &options5, sizeof(options5));
   device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS7, &options7, sizeof(options7));
   device->CheckFeatureSupport(D3D12_FEATURE_ARCHITECTURE1, &architecture, sizeof(architecture));
   printf("Feature level %x_%x, shader model %x.%x\n", levels.MaxSupportedFeatureLevel >> 12, (levels.MaxSupportedFeatureLevel >> 8) & 15,
          model.HighestShaderModel >> 4, model.HighestShaderModel & 15);
   printf("Binding tier %d, tiled resources tier %d, heap tier %d, ray tracing tier %d, mesh shader tier %d, sampler feedback tier %d, UMA %d\n",
          options.ResourceBindingTier, options.TiledResourcesTier, options.ResourceHeapTier, options5.RaytracingTier,
          options7.MeshShaderTier, options7.SamplerFeedbackTier, architecture.UMA);
}

int main(int argc, char **argv) {
   const int frames = argc > 1 ? atoi(argv[1]) : 600, interval = argc > 2 ? atoi(argv[2]) : 1;
   const UINT width = argc > 4 ? atoi(argv[3]) : 960, height = argc > 4 ? atoi(argv[4]) : 540, count = 3;
   setvbuf(stdout, nullptr, _IONBF, 0);

   IDXGIFactory4 *factory;
   IDXGIAdapter1 *adapter;
   ID3D12Device *device;
   TRY(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory)));
   TRY(factory->EnumAdapters1(0, &adapter));
   DXGI_ADAPTER_DESC1 description;
   adapter->GetDesc1(&description);
   printf("Adapter: %ls, %llu MiB\n", description.Description, (unsigned long long)description.DedicatedVideoMemory >> 20);
   TRY(D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_12_0, IID_PPV_ARGS(&device)));
   report(device);

   WNDCLASSA type = {};
   type.lpfnWndProc = window_proc; type.hInstance = GetModuleHandleA(nullptr); type.lpszClassName = "selene-d3d12";
   type.hCursor = LoadCursorA(nullptr, (LPCSTR)IDC_ARROW);
   RegisterClassA(&type);
   RECT area = { 0, 0, (LONG)width, (LONG)height };
   AdjustWindowRect(&area, WS_OVERLAPPEDWINDOW, FALSE);
   HWND window = CreateWindowA("selene-d3d12", "Direct3D 12", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 20, 20,
                               area.right - area.left, area.bottom - area.top, nullptr, nullptr, type.hInstance, nullptr);

   ID3D12CommandQueue *queue;
   D3D12_COMMAND_QUEUE_DESC queue_desc = {};
   TRY(device->CreateCommandQueue(&queue_desc, IID_PPV_ARGS(&queue)));
   DXGI_SWAP_CHAIN_DESC1 chain_desc = {};
   chain_desc.Width = width; chain_desc.Height = height; chain_desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM; chain_desc.SampleDesc.Count = 1;
   chain_desc.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT; chain_desc.BufferCount = count; chain_desc.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
   IDXGISwapChain1 *chain1;
   IDXGISwapChain3 *chain;
   TRY(factory->CreateSwapChainForHwnd(queue, window, &chain_desc, nullptr, nullptr, &chain1));
   TRY(chain1->QueryInterface(IID_PPV_ARGS(&chain)));

   ID3D12DescriptorHeap *views;
   D3D12_DESCRIPTOR_HEAP_DESC heap_desc = { D3D12_DESCRIPTOR_HEAP_TYPE_RTV, count };
   TRY(device->CreateDescriptorHeap(&heap_desc, IID_PPV_ARGS(&views)));
   const UINT step = device->GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV);
   ID3D12Resource *buffers[count];
   ID3D12CommandAllocator *allocators[count];
   for (UINT i = 0; i < count; i++) {
      TRY(chain->GetBuffer(i, IID_PPV_ARGS(&buffers[i])));
      D3D12_CPU_DESCRIPTOR_HANDLE view = views->GetCPUDescriptorHandleForHeapStart();
      view.ptr += i * step;
      device->CreateRenderTargetView(buffers[i], nullptr, view);
      TRY(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT, IID_PPV_ARGS(&allocators[i])));
   }

   D3D12_ROOT_PARAMETER parameter = {};
   parameter.ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS; parameter.Constants.Num32BitValues = 1;
   D3D12_ROOT_SIGNATURE_DESC root_desc = { 1, &parameter };
   ID3DBlob *blob, *errors = nullptr;
   TRY(D3D12SerializeRootSignature(&root_desc, D3D_ROOT_SIGNATURE_VERSION_1, &blob, &errors));
   ID3D12RootSignature *root;
   TRY(device->CreateRootSignature(0, blob->GetBufferPointer(), blob->GetBufferSize(), IID_PPV_ARGS(&root)));
   ID3DBlob *vs = compile("vs", "vs_5_1"), *ps = compile("ps", "ps_5_1");
   D3D12_GRAPHICS_PIPELINE_STATE_DESC pipeline_desc = {};
   pipeline_desc.pRootSignature = root;
   pipeline_desc.VS = { vs->GetBufferPointer(), vs->GetBufferSize() };
   pipeline_desc.PS = { ps->GetBufferPointer(), ps->GetBufferSize() };
   pipeline_desc.BlendState.RenderTarget[0].RenderTargetWriteMask = 15;
   pipeline_desc.SampleMask = ~0u; pipeline_desc.SampleDesc.Count = 1;
   pipeline_desc.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID; pipeline_desc.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
   pipeline_desc.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
   pipeline_desc.NumRenderTargets = 1; pipeline_desc.RTVFormats[0] = chain_desc.Format;
   ID3D12PipelineState *pipeline;
   TRY(device->CreateGraphicsPipelineState(&pipeline_desc, IID_PPV_ARGS(&pipeline)));

   // One row of the frame, to check what was drawn.
   D3D12_HEAP_PROPERTIES readback = { D3D12_HEAP_TYPE_READBACK };
   D3D12_RESOURCE_DESC row = {};
   row.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER; row.Width = (width * 4 + 255) & ~255u; row.Height = 1; row.DepthOrArraySize = 1;
   row.MipLevels = 1; row.SampleDesc.Count = 1; row.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
   ID3D12Resource *pixels;
   TRY(device->CreateCommittedResource(&readback, D3D12_HEAP_FLAG_NONE, &row, D3D12_RESOURCE_STATE_COPY_DEST, nullptr, IID_PPV_ARGS(&pixels)));

   ID3D12GraphicsCommandList *list;
   TRY(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, allocators[0], pipeline, IID_PPV_ARGS(&list)));
   TRY(list->Close());
   ID3D12Fence *fence;
   TRY(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)));
   HANDLE event = CreateEventA(nullptr, FALSE, FALSE, nullptr);
   UINT64 value = 0, done[count] = {};
   auto wait = [&](UINT64 target) {
      if (fence->GetCompletedValue() >= target) return;
      TRY(fence->SetEventOnCompletion(target, event));
      if (WaitForSingleObject(event, 20000) != WAIT_OBJECT_0) check(E_FAIL, "waiting for the GPU");
   };

   LARGE_INTEGER frequency, start, now;
   QueryPerformanceFrequency(&frequency);
   QueryPerformanceCounter(&start);
   int frame = 0, wrong = 0;
   for (MSG message; frame < frames; frame++) {
      while (PeekMessageA(&message, nullptr, 0, 0, PM_REMOVE)) {
         if (message.message == WM_QUIT) return 0;
         TranslateMessage(&message);
         DispatchMessageA(&message);
      }
      const UINT i = chain->GetCurrentBackBufferIndex();
      wait(done[i]);
      TRY(allocators[i]->Reset());
      TRY(list->Reset(allocators[i], pipeline));
      const bool test = frame % 60 == 0;
      const float angle = frame * 0.02f, clear[] = { 0.1f, 0.2f, 0.4f, 1 };
      D3D12_CPU_DESCRIPTOR_HANDLE view = views->GetCPUDescriptorHandleForHeapStart();
      view.ptr += i * step;
      D3D12_VIEWPORT viewport = { 0, 0, (float)width, (float)height, 0, 1 };
      D3D12_RECT scissor = { 0, 0, (LONG)width, (LONG)height };
      barrier(list, buffers[i], D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET);
      list->ClearRenderTargetView(view, clear, 0, nullptr);
      list->OMSetRenderTargets(1, &view, FALSE, nullptr);
      list->SetGraphicsRootSignature(root);
      list->SetGraphicsRoot32BitConstants(0, 1, &angle, 0);
      list->RSSetViewports(1, &viewport);
      list->RSSetScissorRects(1, &scissor);
      list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
      list->DrawInstanced(3, 1, 0, 0);
      D3D12_RESOURCE_STATES state = D3D12_RESOURCE_STATE_RENDER_TARGET;
      if (test) {
         barrier(list, buffers[i], state, D3D12_RESOURCE_STATE_COPY_SOURCE);
         state = D3D12_RESOURCE_STATE_COPY_SOURCE;
         D3D12_TEXTURE_COPY_LOCATION to = {}, from = {};
         to.pResource = pixels; to.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
         to.PlacedFootprint.Footprint = { chain_desc.Format, width, 1, 1, (UINT)row.Width };
         from.pResource = buffers[i]; from.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
         D3D12_BOX box = { 0, height / 2, 0, width, height / 2 + 1, 1 };
         list->CopyTextureRegion(&to, 0, 0, 0, &from, &box);
      }
      barrier(list, buffers[i], state, D3D12_RESOURCE_STATE_PRESENT);
      TRY(list->Close());
      ID3D12CommandList *lists[] = { list };
      queue->ExecuteCommandLists(1, lists);
      TRY(chain->Present(interval, 0));
      TRY(queue->Signal(fence, ++value));
      done[i] = value;
      if (test) {
         wait(value);
         unsigned char *data;
         TRY(pixels->Map(0, nullptr, (void **)&data));
         // The centre mixes the three corners evenly, the edge is background.
         const unsigned char *centre = data + width / 2 * 4;
         const bool good = abs(centre[0] - 85) < 4 && abs(centre[1] - 85) < 4 && abs(centre[2] - 85) < 4 && abs(data[0] - 26) < 2 && abs(data[2] - 102) < 2;
         if (!good) { wrong++; printf("frame %d: centre %d %d %d, edge %d %d %d\n", frame, centre[0], centre[1], centre[2], data[0], data[1], data[2]); }
         pixels->Unmap(0, nullptr);
      }
   }
   wait(value);
   QueryPerformanceCounter(&now);
   TRY(device->GetDeviceRemovedReason());
   const double seconds = double(now.QuadPart - start.QuadPart) / frequency.QuadPart;
   printf("%s: %d frames of %ux%u in %.2f s, %.1f per second, %d wrong\n", wrong ? "FAIL" : "PASS", frame, width, height, seconds, frame / seconds, wrong);
   return wrong != 0;
}
