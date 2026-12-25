// SPDX-License-Identifier: MIT
// Checks what Unreal Engine 5 uses beyond plain Direct3D 12: shader model 6.6
// with bindless heaps and 64-bit atomics, mesh shaders started by
// ExecuteIndirect, async compute, and inline ray tracing. Every result is
// compared with the same calculation on the CPU.
// Usage: sm66.exe [ROUNDS]
#include <initguid.h>
#include <d3d12.h>
#include <dxgi1_6.h>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <vector>
#include "raster_cs.h"
#include "raster_ms.h"
#include "raster_ps.h"
#include "trace_cs.h"

typedef UINT64 u64;
static const UINT WIDTH = 1024, HEIGHT = 1024, TOTAL = 4 << 20, TRIANGLES = 4096;
static ID3D12Device5 *device;
static void check(HRESULT result, const char *what) {
   if (SUCCEEDED(result)) return;
   printf("FAIL: %s: 0x%08lx, device 0x%08lx\n", what, result, device ? device->GetDeviceRemovedReason() : 0);
   ExitProcess(1);
}
#define TRY(call) check(call, #call)
static UINT hash(UINT x) { x ^= x >> 16; x *= 0x7feb352du; x ^= x >> 15; x *= 0x846ca68bu; return x ^ (x >> 16); }

static ID3D12Resource *buffer(u64 size, D3D12_RESOURCE_STATES state, D3D12_HEAP_TYPE heap = D3D12_HEAP_TYPE_DEFAULT) {
   D3D12_HEAP_PROPERTIES properties = {};
   properties.Type = heap;
   D3D12_RESOURCE_DESC desc = {};
   desc.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER; desc.Width = size; desc.Height = 1; desc.DepthOrArraySize = 1; desc.MipLevels = 1;
   desc.SampleDesc.Count = 1; desc.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
   if (heap == D3D12_HEAP_TYPE_DEFAULT) desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
   ID3D12Resource *resource;
   TRY(device->CreateCommittedResource(&properties, D3D12_HEAP_FLAG_NONE, &desc, state, nullptr, IID_PPV_ARGS(&resource)));
   return resource;
}
struct Queue {
   ID3D12CommandQueue *queue;
   ID3D12CommandAllocator *allocator;
   ID3D12GraphicsCommandList6 *list;
   ID3D12Fence *fence;
   u64 value = 0;
   Queue(D3D12_COMMAND_LIST_TYPE type) {
      D3D12_COMMAND_QUEUE_DESC desc = {};
      desc.Type = type;
      TRY(device->CreateCommandQueue(&desc, IID_PPV_ARGS(&queue)));
      TRY(device->CreateCommandAllocator(type, IID_PPV_ARGS(&allocator)));
      TRY(device->CreateCommandList(0, type, allocator, nullptr, IID_PPV_ARGS(&list)));
      TRY(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)));
   }
   void run() {
      TRY(list->Close());
      ID3D12CommandList *lists[] = { list };
      queue->ExecuteCommandLists(1, lists);
      TRY(queue->Signal(fence, ++value));
   }
   void finish() {
      HANDLE event = CreateEventA(nullptr, FALSE, FALSE, nullptr);
      TRY(fence->SetEventOnCompletion(value, event));
      if (WaitForSingleObject(event, 20000) != WAIT_OBJECT_0) check(E_FAIL, "waiting for the GPU");
      CloseHandle(event);
      check(device->GetDeviceRemovedReason(), "device");
      TRY(allocator->Reset());
      TRY(list->Reset(allocator, nullptr));
   }
};
static void barrier(ID3D12GraphicsCommandList6 *list, ID3D12Resource *resource, D3D12_RESOURCE_STATES from, D3D12_RESOURCE_STATES to) {
   D3D12_RESOURCE_BARRIER b = {};
   b.Transition = { resource, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, from, to };
   if (from == to) { b.Type = D3D12_RESOURCE_BARRIER_TYPE_UAV; b.UAV.pResource = resource; }
   list->ResourceBarrier(1, &b);
}
template <typename T, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE Type> struct alignas(void *) Part { D3D12_PIPELINE_STATE_SUBOBJECT_TYPE type = Type; T value = {}; };

int main(int argc, char **argv) {
   setvbuf(stdout, nullptr, _IONBF, 0);
   const int rounds = argc > 1 ? atoi(argv[1]) : 20;
   IDXGIFactory4 *factory;
   IDXGIAdapter1 *adapter;
   TRY(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory)));
   TRY(factory->EnumAdapters1(0, &adapter));
   TRY(D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_12_0, IID_PPV_ARGS(&device)));

   D3D12_FEATURE_DATA_SHADER_MODEL model = { D3D_SHADER_MODEL_6_6 };
   D3D12_FEATURE_DATA_D3D12_OPTIONS1 options1 = {};
   D3D12_FEATURE_DATA_D3D12_OPTIONS5 options5 = {};
   D3D12_FEATURE_DATA_D3D12_OPTIONS7 options7 = {};
   D3D12_FEATURE_DATA_D3D12_OPTIONS9 options9 = {};
   D3D12_FEATURE_DATA_D3D12_OPTIONS11 options11 = {};
   TRY(device->CheckFeatureSupport(D3D12_FEATURE_SHADER_MODEL, &model, sizeof(model)));
   TRY(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS1, &options1, sizeof(options1)));
   TRY(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS5, &options5, sizeof(options5)));
   TRY(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS7, &options7, sizeof(options7)));
   TRY(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS9, &options9, sizeof(options9)));
   TRY(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS11, &options11, sizeof(options11)));
   printf("Shader model %x.%x, wave operations %d, 64-bit integers %d\n", model.HighestShaderModel >> 4, model.HighestShaderModel & 15, options1.WaveOps, options1.Int64ShaderOps);
   printf("64-bit atomics: typed %d, group shared %d, descriptor heap %d\n", options9.AtomicInt64OnTypedResourceSupported,
          options9.AtomicInt64OnGroupSharedSupported, options11.AtomicInt64OnDescriptorHeapResourceSupported);
   printf("Mesh shader tier %d, ray tracing tier %d\n", options7.MeshShaderTier, options5.RaytracingTier);
   if (model.HighestShaderModel < D3D_SHADER_MODEL_6_6 || !options7.MeshShaderTier) check(E_NOTIMPL, "shader model 6.6 with mesh shaders");

   Queue direct(D3D12_COMMAND_LIST_TYPE_DIRECT), compute(D3D12_COMMAND_LIST_TYPE_COMPUTE);
   D3D12_ROOT_PARAMETER parameter = {};
   parameter.ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS; parameter.Constants.Num32BitValues = 6;
   D3D12_ROOT_SIGNATURE_DESC root_desc = { 1, &parameter, 0, nullptr, D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED };
   ID3DBlob *blob, *errors;
   TRY(D3D12SerializeRootSignature(&root_desc, D3D_ROOT_SIGNATURE_VERSION_1, &blob, &errors));
   ID3D12RootSignature *root;
   TRY(device->CreateRootSignature(0, blob->GetBufferPointer(), blob->GetBufferSize(), IID_PPV_ARGS(&root)));

   auto compute_pipeline = [&](const void *code, size_t size) {
      D3D12_COMPUTE_PIPELINE_STATE_DESC desc = {};
      desc.pRootSignature = root; desc.CS = { code, size };
      ID3D12PipelineState *pipeline;
      TRY(device->CreateComputePipelineState(&desc, IID_PPV_ARGS(&pipeline)));
      return pipeline;
   };
   ID3D12PipelineState *raster_cs = compute_pipeline(raster_cs_code, sizeof(raster_cs_code)), *raster_ms;
   struct {
      Part<ID3D12RootSignature *, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE> root;
      Part<D3D12_SHADER_BYTECODE, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS> ms;
      Part<D3D12_SHADER_BYTECODE, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS> ps;
      Part<D3D12_RASTERIZER_DESC, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER> raster;
      Part<UINT, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK> mask;
      Part<DXGI_SAMPLE_DESC, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC> samples;
      Part<D3D12_DEPTH_STENCIL_DESC, D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL> depth;
   } stream;
   stream.root.value = root;
   stream.ms.value = { raster_ms_code, sizeof(raster_ms_code) }; stream.ps.value = { raster_ps_code, sizeof(raster_ps_code) };
   stream.raster.value.FillMode = D3D12_FILL_MODE_SOLID; stream.raster.value.CullMode = D3D12_CULL_MODE_NONE;
   stream.mask.value = ~0u; stream.samples.value.Count = 1;
   D3D12_PIPELINE_STATE_STREAM_DESC stream_desc = { sizeof(stream), &stream };
   TRY(((ID3D12Device2 *)device)->CreatePipelineState(&stream_desc, IID_PPV_ARGS(&raster_ms)));

   // Two targets, one per queue, and the results of the rays.
   const u64 size = u64(WIDTH) * HEIGHT * 8;
   ID3D12Resource *targets[2], *hits = buffer(TRIANGLES * 4, D3D12_RESOURCE_STATE_COMMON);
   ID3D12Resource *zeros = buffer(size, D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_HEAP_TYPE_UPLOAD), *back[2], *hits_back = buffer(TRIANGLES * 4, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_HEAP_TYPE_READBACK);
   ID3D12DescriptorHeap *heap;
   D3D12_DESCRIPTOR_HEAP_DESC heap_desc = { D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, 100000, D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE };
   TRY(device->CreateDescriptorHeap(&heap_desc, IID_PPV_ARGS(&heap)));
   const UINT step = device->GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
   auto view = [&](UINT index, ID3D12Resource *resource, u64 bytes) {
      D3D12_UNORDERED_ACCESS_VIEW_DESC desc = {};
      desc.Format = DXGI_FORMAT_R32_TYPELESS; desc.ViewDimension = D3D12_UAV_DIMENSION_BUFFER;
      desc.Buffer.NumElements = UINT(bytes / 4); desc.Buffer.Flags = D3D12_BUFFER_UAV_FLAG_RAW;
      D3D12_CPU_DESCRIPTOR_HANDLE handle = heap->GetCPUDescriptorHandleForHeapStart();
      handle.ptr += u64(index) * step;
      device->CreateUnorderedAccessView(resource, nullptr, &desc, handle);
   };
   void *mapped;
   TRY(zeros->Map(0, nullptr, &mapped)); memset(mapped, 0, size);
   const UINT indices[2] = { 77777, 99999 };
   for (int i = 0; i < 2; i++) {
      targets[i] = buffer(size, D3D12_RESOURCE_STATE_COMMON);
      back[i] = buffer(size, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_HEAP_TYPE_READBACK);
      view(indices[i], targets[i], size);
   }
   view(5, hits, TRIANGLES * 4);

   D3D12_INDIRECT_ARGUMENT_DESC argument = {};
   argument.Type = D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH;
   D3D12_COMMAND_SIGNATURE_DESC signature_desc = { sizeof(D3D12_DISPATCH_MESH_ARGUMENTS), 1, &argument };
   ID3D12CommandSignature *signature;
   TRY(device->CreateCommandSignature(&signature_desc, nullptr, IID_PPV_ARGS(&signature)));
   ID3D12Resource *arguments = buffer(256, D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_HEAP_TYPE_UPLOAD);
   TRY(arguments->Map(0, nullptr, &mapped));
   // A dispatch may start 65,535 groups in one direction.
   const UINT dispatches = TOTAL / 32 / 32768;
   check(dispatches <= 16 ? S_OK : E_FAIL, "argument count");
   for (UINT i = 0; i < dispatches; i++) ((D3D12_DISPATCH_MESH_ARGUMENTS *)mapped)[i] = { 32768, 1, 1 };

   std::vector<u64> expected(u64(WIDTH) * HEIGHT);
   u64 wrong = 0;
   const UINT used = 32768 * 32; // Every dispatch starts at group 0 again.
   for (int round = 0; round < rounds; round++) {
      const UINT seed = hash(round + 1);
      memset(expected.data(), 0, size);
      for (UINT id = 0; id < used; id++) {
         u64 &at = expected[hash(id * 2 + seed) % (WIDTH * HEIGHT)];
         const u64 value = u64(hash(id * 2 + 1 + seed)) << 32 | id;
         if (value > at) at = value;
      }
      for (int i = 0; i < 2; i++) {
         Queue &q = i ? compute : direct;
         ID3D12GraphicsCommandList6 *list = q.list;
         const UINT constants[] = { indices[i], used, WIDTH, HEIGHT, seed, 0 };
         list->CopyBufferRegion(targets[i], 0, zeros, 0, size);
         barrier(list, targets[i], D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
         list->SetDescriptorHeaps(1, &heap);
         if (i) {
            list->SetComputeRootSignature(root); list->SetPipelineState(raster_cs);
            list->SetComputeRoot32BitConstants(0, 6, constants, 0);
            list->Dispatch(used / 64, 1, 1);
         } else {
            D3D12_VIEWPORT viewport = { 0, 0, float(WIDTH), float(HEIGHT), 0, 1 };
            D3D12_RECT scissor = { 0, 0, LONG(WIDTH), LONG(HEIGHT) };
            list->SetGraphicsRootSignature(root); list->SetPipelineState(raster_ms);
            list->SetGraphicsRoot32BitConstants(0, 6, constants, 0);
            list->RSSetViewports(1, &viewport); list->RSSetScissorRects(1, &scissor);
            list->ExecuteIndirect(signature, dispatches, arguments, 0, nullptr, 0);
         }
         barrier(list, targets[i], D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
         list->CopyBufferRegion(back[i], 0, targets[i], 0, size);
         q.run();
      }
      for (int i = 0; i < 2; i++) {
         (i ? compute : direct).finish();
         const u64 *result;
         TRY(back[i]->Map(0, nullptr, (void **)&result));
         u64 bad = 0;
         for (size_t k = 0; k < expected.size(); k++) bad += result[k] != expected[k];
         if (bad && !wrong) printf("%s, round %d: %llu of %zu pixels wrong\n", i ? "compute" : "mesh shader", round, (unsigned long long)bad, expected.size());
         wrong += bad;
         back[i]->Unmap(0, nullptr);
      }
   }
   printf("%d rounds of %u points with mesh shaders and with async compute: %llu wrong pixels\n", rounds, used, (unsigned long long)wrong);

   if (options5.RaytracingTier >= D3D12_RAYTRACING_TIER_1_1) {
      ID3D12Resource *vertices = buffer(TRIANGLES * 36, D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_HEAP_TYPE_UPLOAD);
      float *v;
      TRY(vertices->Map(0, nullptr, (void **)&v));
      for (UINT i = 0; i < TRIANGLES; i++) { const float x = float(i); const float t[] = { x, 0, 0, x + 1, 0, 0, x, 1, 0 }; memcpy(v + i * 9, t, sizeof(t)); }
      D3D12_RAYTRACING_GEOMETRY_DESC geometry = {};
      geometry.Flags = D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE;
      geometry.Triangles.VertexFormat = DXGI_FORMAT_R32G32B32_FLOAT; geometry.Triangles.VertexCount = TRIANGLES * 3;
      geometry.Triangles.VertexBuffer = { vertices->GetGPUVirtualAddress(), 12 };
      ID3D12Resource *instances = buffer(sizeof(D3D12_RAYTRACING_INSTANCE_DESC), D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_HEAP_TYPE_UPLOAD), *structures[2];
      for (int top = 0; top < 2; top++) {
         D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC build = {};
         build.Inputs.Type = top ? D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL : D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL;
         build.Inputs.NumDescs = 1;
         if (top) build.Inputs.InstanceDescs = instances->GetGPUVirtualAddress(); else build.Inputs.pGeometryDescs = &geometry;
         D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO info = {};
         device->GetRaytracingAccelerationStructurePrebuildInfo(&build.Inputs, &info);
         structures[top] = buffer(info.ResultDataMaxSizeInBytes, D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE);
         build.DestAccelerationStructureData = structures[top]->GetGPUVirtualAddress();
         build.ScratchAccelerationStructureData = buffer(info.ScratchDataSizeInBytes, D3D12_RESOURCE_STATE_COMMON)->GetGPUVirtualAddress();
         if (top) {
            D3D12_RAYTRACING_INSTANCE_DESC *instance;
            TRY(instances->Map(0, nullptr, (void **)&instance));
            memset(instance, 0, sizeof(*instance));
            for (int k = 0; k < 3; k++) instance->Transform[k][k] = 1;
            instance->InstanceMask = 0xff; instance->AccelerationStructure = structures[0]->GetGPUVirtualAddress();
         }
         compute.list->BuildRaytracingAccelerationStructure(&build, 0, nullptr);
         barrier(compute.list, structures[top], D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE, D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE);
      }
      D3D12_SHADER_RESOURCE_VIEW_DESC scene = {};
      scene.ViewDimension = D3D12_SRV_DIMENSION_RAYTRACING_ACCELERATION_STRUCTURE; scene.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
      scene.RaytracingAccelerationStructure.Location = structures[1]->GetGPUVirtualAddress();
      D3D12_CPU_DESCRIPTOR_HANDLE handle = heap->GetCPUDescriptorHandleForHeapStart(); handle.ptr += 6 * step;
      device->CreateShaderResourceView(nullptr, &scene, handle);
      const UINT constants[] = { 5, TRIANGLES, 0, 0, 0, 6 };
      compute.list->SetDescriptorHeaps(1, &heap);
      compute.list->SetComputeRootSignature(root); compute.list->SetPipelineState(compute_pipeline(trace_cs_code, sizeof(trace_cs_code)));
      compute.list->SetComputeRoot32BitConstants(0, 6, constants, 0);
      compute.list->Dispatch(TRIANGLES / 64, 1, 1);
      barrier(compute.list, hits, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
      compute.list->CopyBufferRegion(hits_back, 0, hits, 0, TRIANGLES * 4);
      compute.run();
      compute.finish();
      const UINT *result;
      UINT bad = 0;
      TRY(hits_back->Map(0, nullptr, (void **)&result));
      for (UINT i = 0; i < TRIANGLES; i++) bad += result[i] != i;
      printf("%u rays: %u missed their triangle\n", TRIANGLES, bad);
      wrong += bad;
   }
   printf("%s: shader model 6.6\n", wrong ? "FAIL" : "PASS");
   fflush(stdout);
   TerminateProcess(GetCurrentProcess(), wrong ? 1 : 0);
}
