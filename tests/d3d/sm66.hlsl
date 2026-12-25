// SPDX-License-Identifier: MIT
// Shaders for sm66.cpp. Points with a pseudo-random place and depth go into a
// buffer with 64-bit atomics, as Nanite's rasterisers do, and the nearest wins.
cbuffer Constants : register(b0) { uint target_index; uint count; uint width; uint height; uint seed; uint scene_index; };

uint hash(uint x) { x ^= x >> 16; x *= 0x7feb352du; x ^= x >> 15; x *= 0x846ca68bu; return x ^ (x >> 16); }
uint place(uint id) { return hash(id * 2 + seed) % (width * height); }
uint64_t value(uint id) { return (uint64_t)hash(id * 2 + 1 + seed) << 32 | id; }

[numthreads(64, 1, 1)] void raster_cs(uint id : SV_DispatchThreadID) {
   RWByteAddressBuffer target = ResourceDescriptorHeap[NonUniformResourceIndex(target_index)];
   if (id < count) target.InterlockedMax64(place(id) * 8, value(id));
}

struct Vertex { float4 position : SV_Position; };
struct Primitive { nointerpolation uint id : ID; };
[outputtopology("triangle")] [numthreads(32, 1, 1)]
void raster_ms(uint group : SV_GroupID, uint i : SV_GroupThreadID, out vertices Vertex v[96], out indices uint3 t[32], out primitives Primitive p[32]) {
   SetMeshOutputCounts(96, 32);
   const uint id = group * 32 + i, at = place(id);
   const float2 centre = float2(at % width, at / width) + 0.5, scale = float2(2.0 / width, -2.0 / height);
   const float2 corners[3] = { float2(-0.45, -0.45), float2(0.45, -0.45), float2(0, 0.45) };
   for (uint k = 0; k < 3; k++) v[i * 3 + k].position = float4((centre + corners[k]) * scale + float2(-1, 1), 0.5, 1);
   t[i] = uint3(0, 1, 2) + i * 3;
   p[i].id = id;
}
void raster_ps(Vertex v, Primitive p) {
   RWByteAddressBuffer target = ResourceDescriptorHeap[target_index];
   target.InterlockedMax64((uint(v.position.y) * width + uint(v.position.x)) * 8, value(p.id));
}

// Rays aimed at one triangle each.
[numthreads(64, 1, 1)] void trace_cs(uint id : SV_DispatchThreadID) {
   RaytracingAccelerationStructure scene = ResourceDescriptorHeap[scene_index];
   RWByteAddressBuffer target = ResourceDescriptorHeap[target_index];
   RayDesc ray; ray.Origin = float3(id + 0.4, 0.3, -1); ray.Direction = float3(0, 0, 1); ray.TMin = 0; ray.TMax = 10;
   RayQuery<RAY_FLAG_NONE> query;
   query.TraceRayInline(scene, 0, 0xff, ray);
   while (query.Proceed()) if (query.CandidateType() == CANDIDATE_NON_OPAQUE_TRIANGLE) query.CommitNonOpaqueTriangleHit();
   if (id < count) target.Store(id * 4, query.CommittedStatus() == COMMITTED_TRIANGLE_HIT ? query.CommittedPrimitiveIndex() : ~0u);
}
