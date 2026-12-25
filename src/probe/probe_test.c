/* SPDX-License-Identifier: MIT
 * Gate 1 and 2 test. The "extra" word and the replies are only ever written by
 * the host, so matching a fresh random value proves the round trip.
 * Usage: probe_test [sessions] [cycles per session] */
#include <windows.h>
#include <initguid.h>
#include <cfgmgr32.h>
#include <winioctl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "probe_ioctl.h"

enum { HEAD = 0, TAIL = 64, STATUS = 128, BUFFER = 4096, BUFFER_SIZE = 16384, EXTRA = 20480, RING_SIZE = 65536 };
enum { CMD_SET_REPLY = 178, CMD_VERSION = 137, CMD_CREATE_RING = 188, CMD_NOTIFY_RING = 190, CMD_WRITE_EXTRA = 191 };
enum { STATUS_IDLE = 1, STATUS_FATAL = 2 };
static const uint64_t RING_ID = 0x53454c454e45;

typedef struct { uint8_t data[256]; uint32_t size; } stream;
static void u32(stream *s, uint32_t v) { memcpy(s->data + s->size, &v, 4); s->size += 4; }
static void u64(stream *s, uint64_t v) { memcpy(s->data + s->size, &v, 8); s->size += 8; }

static HANDLE dev;
static uint8_t *ring, *reply;
static uint32_t tail;
static double freq;
#define FAIL(...) do { printf("FAIL: " __VA_ARGS__); printf(" (error %lu)\n", GetLastError()); exit(1); } while (0)
static double now(void) { LARGE_INTEGER t; QueryPerformanceCounter(&t); return t.QuadPart / freq; }
static uint32_t load(uint8_t *p) { return __atomic_load_n((uint32_t *)p, __ATOMIC_ACQUIRE); }
static void control(DWORD code, void *in, DWORD in_size, void *out, DWORD out_size, const char *what)
{
    DWORD got;
    if (!DeviceIoControl(dev, code, in, in_size, out, out_size, &got, NULL) || got != out_size) FAIL("%s", what);
}
static void submit(stream *s) { control(IOCTL_PROBE_SUBMIT, s->data, s->size, NULL, 0, "submit"); }
static void wait_for(uint8_t *p, uint32_t value, const char *what)
{
    double end = now() + 2;
    while (load(p) != value) {
        if (load(ring + STATUS) & STATUS_FATAL) FAIL("%s: host reports a fatal ring error", what);
        if (now() > end) FAIL("%s: wanted %#x, still %#x", what, value, load(p));
        YieldProcessor();
    }
}
static void ring_write(const stream *s)
{
    for (uint32_t i = 0; i < s->size; i++) ring[BUFFER + ((tail + i) & (BUFFER_SIZE - 1))] = s->data[i];
    tail += s->size;
    __atomic_store_n((uint32_t *)(ring + TAIL), tail, __ATOMIC_SEQ_CST);
    __atomic_thread_fence(__ATOMIC_SEQ_CST);
    if (load(ring + STATUS) & STATUS_IDLE) {
        stream n = { 0 };
        u32(&n, CMD_NOTIFY_RING); u32(&n, 0); u64(&n, RING_ID); u32(&n, tail); u32(&n, 0);
        submit(&n);
    }
}

static void open_device(void)
{
    WCHAR path[512];
    if (CM_Get_Device_Interface_ListW((GUID *)&GUID_SELENE_PROBE, NULL, path, 512, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) || !path[0]) FAIL("probe device not found");
    dev = CreateFileW(path, GENERIC_READ | GENERIC_WRITE, 0, NULL, OPEN_EXISTING, 0, NULL);
    if (dev == INVALID_HANDLE_VALUE) FAIL("open");
}

int main(int argc, char **argv)
{
    int sessions = argc > 1 ? atoi(argv[1]) : 3, cycles = argc > 2 ? atoi(argv[2]) : 1000;
    LARGE_INTEGER f; QueryPerformanceFrequency(&f); freq = (double)f.QuadPart;
    LARGE_INTEGER seed; QueryPerformanceCounter(&seed); uint32_t x = seed.LowPart | 1;
    for (int n = 0; n < sessions; n++) {
        probe_info info; probe_blob rb, pb; uint32_t size = RING_SIZE;
        open_device();
        control(IOCTL_PROBE_INFO, NULL, 0, &info, sizeof info, "info");
        if (!n) printf("features %#llx, %u capsets, Venus capset v%u (%u bytes, wire format %u), aperture %llu MiB\n",
                       (unsigned long long)info.features, info.num_capsets, info.venus_version, info.venus_size,
                       *(uint32_t *)info.capset, (unsigned long long)info.aperture_size >> 20);
        control(IOCTL_PROBE_CONTEXT, NULL, 0, NULL, 0, "create context");
        control(IOCTL_PROBE_BLOB, &size, 4, &rb, sizeof rb, "create ring blob");
        control(IOCTL_PROBE_BLOB, &size, 4, &pb, sizeof pb, "create reply blob");
        ring = (uint8_t *)rb.address; reply = (uint8_t *)pb.address; tail = 0;
        memset(ring, 0, RING_SIZE);
        if (!n) printf("host memory mapped at %p and %p, cache type %u\n", ring, reply, rb.map_info & 15);

        stream s = { 0 };
        u32(&s, CMD_CREATE_RING); u32(&s, 0); u64(&s, RING_ID); u64(&s, 1);
        u32(&s, 1000384000); u64(&s, 0); u32(&s, 0); u32(&s, rb.resource_id);
        u64(&s, 0); u64(&s, RING_SIZE); u64(&s, 5000000);
        u64(&s, HEAD); u64(&s, TAIL); u64(&s, STATUS); u64(&s, BUFFER); u64(&s, BUFFER_SIZE); u64(&s, EXTRA); u64(&s, 4);
        submit(&s);

        double extra_time = 0, call_time = 0; uint32_t version = 0; int idle = 0;
        for (int i = 0; i < cycles; i++) {
            x ^= x << 13; x ^= x >> 17; x ^= x << 5;
            if (i % 50 == 49) { Sleep(20); idle += load(ring + STATUS) & STATUS_IDLE; }
            double t = now();
            s.size = 0; u32(&s, CMD_WRITE_EXTRA); u32(&s, 0); u64(&s, RING_ID); u64(&s, 0); u32(&s, x);
            submit(&s); wait_for(ring + EXTRA, x, "host write");
            extra_time += now() - t;

            uint32_t at = (i % 1000) * 64, *r = (uint32_t *)(reply + at);
            memset(r, 0xcc, 64);
            t = now();
            s.size = 0; u32(&s, CMD_SET_REPLY); u32(&s, 0); u64(&s, 1); u32(&s, pb.resource_id); u64(&s, at); u64(&s, 64);
            u32(&s, CMD_VERSION); u32(&s, 1); u64(&s, 1);
            ring_write(&s); wait_for(ring + HEAD, tail, "ring");
            call_time += now() - t;
            if (r[0] != CMD_VERSION || r[1] != 0 || r[2] != 1 || r[3] != 0) FAIL("cycle %d: bad reply %#x %#x %#x", i, r[0], r[1], r[2]);
            version = r[4];
        }
        printf("session %d: %d cycles ok, Vulkan %u.%u.%u, %u bytes through ring, %d idle wakes, host write %.1f us, ring call %.1f us\n",
               n + 1, cycles, version >> 22, (version >> 12) & 1023, version & 4095, tail, idle, extra_time / cycles * 1e6, call_time / cycles * 1e6);
        CloseHandle(dev);
    }
    puts("PASS");
}
