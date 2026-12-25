/* SPDX-License-Identifier: MIT */
#include "virtqueue.h"

#if defined(_MSC_VER)
#include <intrin.h>
#define FULL_BARRIER() _mm_mfence()
#define ORDER_BARRIER() _ReadWriteBarrier()
#else
#define FULL_BARRIER() __atomic_thread_fence(__ATOMIC_SEQ_CST)
#define ORDER_BARRIER() __atomic_thread_fence(__ATOMIC_ACQ_REL)
#endif

enum { DESC_NEXT = 1, DESC_WRITE = 2, USED_NO_NOTIFY = 1 };

static size_t avail_offset(uint16_t size) { return sizeof(vq_desc) * size; }
static size_t used_offset(uint16_t size)
{
    return (avail_offset(size) + 2u * (3u + size) + 3u) & ~(size_t)3u;
}

size_t vq_memory_size(uint16_t size)
{
    return used_offset(size) + 2u * 3u + sizeof(vq_used_elem) * size;
}

bool vq_init(virtqueue *vq, uint16_t size, void *memory, uint64_t memory_pa)
{
    uint8_t *base = memory;
    if (!size || size > VQ_MAX_SIZE || (size & (size - 1)) || ((uintptr_t)base & 15) || (memory_pa & 15))
        return false;
    for (size_t i = 0; i < vq_memory_size(size); i++) ((volatile uint8_t *)base)[i] = 0;
    vq->size = vq->num_free = size;
    vq->free_head = vq->last_used = vq->last_kick = 0;
    vq->broken = false;
    vq->desc = memory;
    vq->avail = (volatile uint16_t *)(base + avail_offset(size));
    vq->used = (volatile uint16_t *)(base + used_offset(size));
    vq->desc_pa = memory_pa;
    vq->avail_pa = memory_pa + avail_offset(size);
    vq->used_pa = memory_pa + used_offset(size);
    for (uint16_t i = 0; i < size; i++) {
        vq->next[i] = (uint16_t)(i + 1);
        vq->chain_len[i] = 0;
        vq->cookie[i] = NULL;
    }
    return true;
}

bool vq_add(virtqueue *vq, const vq_segment *segments, unsigned out, unsigned in, void *cookie)
{
    if (vq->broken || !cookie || out > vq->size || in > vq->size) return false;
    unsigned count = out + in;
    if (!count || count > vq->num_free) return false;

    uint16_t head = vq->free_head, slot = head;
    for (unsigned i = 0; i < count; i++) {
        vq_desc *d = &vq->desc[slot];
        d->addr = segments[i].addr;
        d->len = segments[i].len;
        d->flags = (uint16_t)((i >= out ? DESC_WRITE : 0) | (i + 1 < count ? DESC_NEXT : 0));
        d->next = i + 1 < count ? vq->next[slot] : 0;
        slot = vq->next[slot];
    }
    vq->free_head = slot;
    vq->num_free = (uint16_t)(vq->num_free - count);
    vq->chain_len[head] = (uint16_t)count;
    vq->cookie[head] = cookie;

    uint16_t index = vq->avail[1];
    vq->avail[2 + (index & (vq->size - 1))] = head;
    ORDER_BARRIER();                    /* descriptors visible before the index */
    vq->avail[1] = (uint16_t)(index + 1);
    return true;
}

bool vq_should_kick(virtqueue *vq)
{
    uint16_t index = vq->avail[1];
    if (index == vq->last_kick) return false;
    vq->last_kick = index;
    FULL_BARRIER();                     /* publish the index before reading flags */
    return !(vq->used[0] & USED_NO_NOTIFY);
}

void *vq_pop(virtqueue *vq, uint32_t *written)
{
    if (vq->broken) return NULL;
    uint16_t pending = (uint16_t)(vq->used[1] - vq->last_used);
    if (!pending) return NULL;
    if (pending > vq->size) { vq->broken = true; return NULL; }
    ORDER_BARRIER();                    /* read the index before the entry */

    volatile vq_used_elem *ring = (volatile vq_used_elem *)(vq->used + 2);
    uint32_t id = ring[vq->last_used & (vq->size - 1)].id;
    uint32_t len = ring[vq->last_used & (vq->size - 1)].len;
    if (id >= vq->size || !vq->cookie[id]) { vq->broken = true; return NULL; }

    void *cookie = vq->cookie[id];
    uint16_t tail = (uint16_t)id;
    for (uint16_t i = 1; i < vq->chain_len[id]; i++) tail = vq->next[tail];
    vq->next[tail] = vq->free_head;
    vq->free_head = (uint16_t)id;
    vq->num_free = (uint16_t)(vq->num_free + vq->chain_len[id]);
    vq->chain_len[id] = 0;
    vq->cookie[id] = NULL;
    vq->last_used++;
    if (written) *written = len;
    return cookie;
}
