/* SPDX-License-Identifier: MIT
 * Split virtqueue, driver side. No allocation, no locking, no OS calls:
 * the caller owns the memory and serialises access. */
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#define VQ_MAX_SIZE 256u

typedef struct { uint64_t addr; uint32_t len; } vq_segment;
typedef struct { uint64_t addr; uint32_t len; uint16_t flags, next; } vq_desc;
typedef struct { uint32_t id, len; } vq_used_elem;

typedef struct {
    uint16_t size, num_free, free_head, last_used, last_kick;
    bool broken;                        /* the device broke the protocol; reset it */
    vq_desc *desc;
    volatile uint16_t *avail;           /* flags, idx, ring[size] */
    volatile uint16_t *used;            /* flags, idx, then vq_used_elem[size] */
    uint64_t desc_pa, avail_pa, used_pa;
    /* Private copies, so a misbehaving device cannot corrupt the free list. */
    uint16_t next[VQ_MAX_SIZE], chain_len[VQ_MAX_SIZE];
    void *cookie[VQ_MAX_SIZE];
} virtqueue;

/* Bytes of physically contiguous, 16-byte aligned memory for a queue. */
size_t vq_memory_size(uint16_t size);
/* size must be a power of two, at most VQ_MAX_SIZE. */
bool vq_init(virtqueue *vq, uint16_t size, void *memory, uint64_t memory_pa);
/* Queue one request: `out` device-readable segments, then `in` device-writable
 * ones. False if the queue is full, broken or the arguments are invalid. */
bool vq_add(virtqueue *vq, const vq_segment *segments, unsigned out, unsigned in, void *cookie);
/* True if the device needs a notification for requests added since last call. */
bool vq_should_kick(virtqueue *vq);
/* Next completed request's cookie, or NULL. *written is the bytes it wrote. */
void *vq_pop(virtqueue *vq, uint32_t *written);
