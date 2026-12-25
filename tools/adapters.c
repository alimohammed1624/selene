/* SPDX-License-Identifier: MIT
 * Lists adapters the way Mesa's Windows Venus backend finds them: unfiltered
 * D3DKMTEnumAdapters3, then the PCI IDs. Exit 0 if a virtio-gpu is present. */
#include <windows.h>
#include <stdio.h>

typedef UINT KMT;
typedef struct { KMT adapter; LUID luid; ULONG sources; BOOL precise; } adapter_info;
typedef struct { ULONGLONG filter; ULONG count; adapter_info *adapters; } enum_adapters3;
typedef struct { KMT adapter; int type; void *data; UINT size; } query_info;
enum { Q_DRIVERVERSION = 13, Q_DEVICEIDS = 31 };

int main(void)
{
    HMODULE gdi = LoadLibraryA("gdi32.dll");
    LONG (WINAPI *enumerate)(enum_adapters3 *) = (void *)GetProcAddress(gdi, "D3DKMTEnumAdapters3");
    LONG (WINAPI *query)(query_info *) = (void *)GetProcAddress(gdi, "D3DKMTQueryAdapterInfo");
    adapter_info list[32];
    enum_adapters3 e = { 0, 32, list };
    if (!enumerate || !query) { puts("D3DKMT entry points missing"); return 2; }
    LONG s = enumerate(&e);
    if (s) { printf("enumerate failed: %#lx\n", (unsigned long)s); return 2; }
    int found = 0;
    for (ULONG i = 0; i < e.count; i++) {
        UINT ids[7] = { 0 }; int version = 0;
        query_info q = { list[i].adapter, Q_DEVICEIDS, ids, sizeof ids };
        LONG a = query(&q);
        q.type = Q_DRIVERVERSION; q.data = &version; q.size = sizeof version;
        LONG b = query(&q);
        printf("adapter %lu: vendor %04x device %04x, %lu outputs, WDDM %d.%d (status %#lx %#lx)\n", i, ids[1], ids[2],
               list[i].sources, version / 1000, version % 1000 / 100, (unsigned long)a, (unsigned long)b);
        found |= ids[1] == 0x1af4 && ids[2] == 0x1050;
    }
    puts(found ? "PASS: virtio-gpu adapter visible" : "FAIL: no virtio-gpu adapter");
    return !found;
}
