/* SPDX-License-Identifier: MIT
 * The few compiler support routines a kernel driver needs.
 *
 * The 28000 WDK libraries supply these as "function override" objects. lld does
 * not understand those and emits sections with no access flags. Windows may load
 * such an image or may bugcheck while loading it (0x1A, subtype 0x101b).
 * Linking this file ahead of ntoskrnl.lib keeps those objects out. */
#include <intrin.h>
#include <stddef.h>
#include <stdint.h>

/* Assembly on purpose: clang lowers __stosb to a memset call, which here would
 * be a call to itself. */
void *memset(void *d, int c, size_t n)
{
    void *p = d;
    __asm__ volatile("rep stosb" : "+D"(p), "+c"(n) : "a"((unsigned char)c) : "memory");
    return d;
}
void *memcpy(void *d, const void *s, size_t n)
{
    void *p = d;
    __asm__ volatile("rep movsb" : "+D"(p), "+S"(s), "+c"(n) : : "memory");
    return d;
}
void *memmove(void *d, const void *s, size_t n)
{
    if ((uintptr_t)d - (uintptr_t)s >= n) return memcpy(d, s, n);
    volatile unsigned char *to = d; const volatile unsigned char *from = s;
    while (n--) to[n] = from[n];
    return d;
}
int memcmp(const void *a, const void *b, size_t n)
{
    const volatile unsigned char *x = a, *y = b;
    for (; n; n--, x++, y++) if (*x != *y) return *x - *y;
    return 0;
}

/* Microsoft's prebuilt KMDF stub is compiled with control-flow guard and stack
 * cookies. Selene images do not enable CFG, so its thunks pass straight through. */
void selene_guard_check(void);
void _guard_dispatch_icall(void);
__asm__(".globl selene_guard_check\nselene_guard_check:\n\tret\n"
        ".globl _guard_dispatch_icall\n_guard_dispatch_icall:\n\tjmp rax\n");
void (*const __guard_check_icall_fptr)(void) = selene_guard_check;
void (*const __guard_dispatch_icall_fptr)(void) = _guard_dispatch_icall;

uintptr_t __security_cookie = 0x2b992ddfa232;
void __security_init_cookie(void)
{
    __security_cookie = (__rdtsc() ^ (uintptr_t)&__security_cookie) & 0xffffffffffff;
}
void __security_check_cookie(uintptr_t cookie)
{
    if (cookie != __security_cookie) __fastfail(2 /* FAST_FAIL_STACK_COOKIE_CHECK_FAILURE */);
}
