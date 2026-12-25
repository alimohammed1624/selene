/* SPDX-License-Identifier: MIT
 * Drives the queue against a fake device that completes requests out of order. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "virtqueue.h"

#define CHECK(x) do { if (!(x)) { printf("FAIL %s:%d %s\n", __FILE__, __LINE__, #x); exit(1); } } while (0)

static virtqueue vq;
static uint16_t dev_seen;

static uint16_t dev_take(void)
{
    CHECK(dev_seen != vq.avail[1]);
    return vq.avail[2 + (dev_seen++ & (vq.size - 1))];
}
static void dev_complete(uint32_t id, uint32_t len)
{
    volatile vq_used_elem *ring = (volatile vq_used_elem *)(vq.used + 2);
    uint16_t i = vq.used[1];
    ring[i & (vq.size - 1)].id = id;
    ring[i & (vq.size - 1)].len = len;
    __atomic_thread_fence(__ATOMIC_RELEASE);
    vq.used[1] = (uint16_t)(i + 1);
}

int main(void)
{
    void *mem = aligned_alloc(4096, 8192);
    CHECK(vq_memory_size(64) <= 8192);
    CHECK(!vq_init(&vq, 48, mem, 0x10000));
    CHECK(!vq_init(&vq, 64, mem, 0x10001));
    CHECK(vq_init(&vq, 64, mem, 0x10000));
    CHECK(!vq_should_kick(&vq) && !vq_pop(&vq, NULL));

    vq_segment seg[65] = { { 0x1000, 24 }, { 0x2000, 100 }, { 0x3000, 32 } };
    int a;
    CHECK(vq_add(&vq, seg, 2, 1, &a) && vq_should_kick(&vq) && !vq_should_kick(&vq));
    uint16_t h = dev_take();
    vq_desc *d = &vq.desc[h];
    CHECK(d->addr == 0x1000 && d->len == 24 && d->flags == 1);
    d = &vq.desc[d->next]; CHECK(d->addr == 0x2000 && d->flags == 1);
    d = &vq.desc[d->next]; CHECK(d->addr == 0x3000 && d->flags == 2);
    /* The device scribbling on descriptors must not corrupt our free list. */
    memset(vq.desc, 0xff, sizeof(vq_desc) * 64);
    dev_complete(h, 32);
    uint32_t len = 0;
    CHECK(vq_pop(&vq, &len) == &a && len == 32 && vq.num_free == 64);

    CHECK(!vq_add(&vq, seg, 0, 0, &a) && !vq_add(&vq, seg, 60, 5, &a));
    CHECK(vq_add(&vq, seg, 60, 4, &a) && !vq_add(&vq, seg, 1, 0, &a));
    dev_complete(dev_take(), 0); CHECK(vq_pop(&vq, NULL) == &a && vq.num_free == 64);

    /* 300k random requests, completed out of order; wraps the 16-bit indices. */
    static int live[300001];
    uint16_t held[64]; unsigned nheld = 0, added = 0, done = 0;
    srand(1);
    while (done < 300000) {
        unsigned n = 1 + rand() % 4;
        if (added < 300000 && rand() % 2 && vq_add(&vq, seg, n, rand() % 2, &live[added])) {
            live[added++] = 1; held[nheld++] = dev_take();
        } else if (nheld) {
            unsigned k = rand() % nheld;
            dev_complete(held[k], k); held[k] = held[--nheld];
            int *c = vq_pop(&vq, &len);
            CHECK(c && *c == 1 && len == k); *c = 2; done++;
        }
    }
    CHECK(vq.num_free == 64 && !vq_pop(&vq, NULL) && !vq.broken);

    vq.used[0] = 1;
    CHECK(vq_add(&vq, seg, 1, 0, &a) && !vq_should_kick(&vq));
    h = dev_take(); dev_complete(h, 0); CHECK(vq_pop(&vq, NULL) == &a);
    dev_complete(h, 0);                 /* completed twice */
    CHECK(!vq_pop(&vq, NULL) && vq.broken && !vq_add(&vq, seg, 1, 0, &a));
    CHECK(vq_init(&vq, 64, mem, 0x10000)); dev_seen = 0;
    dev_complete(9999, 0);              /* id out of range */
    CHECK(!vq_pop(&vq, NULL) && vq.broken);
    free(mem);
    puts("virtqueue: ok");
}
