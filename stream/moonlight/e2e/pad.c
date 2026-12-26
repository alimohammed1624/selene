/* pad.so: two gamepads that exist only inside the test's Moonlight.
 * SDL opens /dev/input/event90 and event91, which are named pipes here. This library answers
 * the questions a real device node would answer (they are in linux/input.h), and writes
 * vibration to PAD_DIR/rumble.log. No device of the computer is touched. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/input.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <unistd.h>

static struct ff_effect effects[2][16];
static int pad_of_path(const char *p) { return !p ? -1 : !strcmp(p, "/dev/input/event90") ? 0 : !strcmp(p, "/dev/input/event91") ? 1 : -1; }
static int pad_of_fd(int fd) {
  char link[40], path[256]; int e = errno;
  snprintf(link, sizeof link, "/proc/self/fd/%d", fd);
  ssize_t n = readlink(link, path, sizeof path - 1); errno = e;
  if (n <= 0) return -1;
  path[n] = 0; return pad_of_path(path);
}
static void note(const char *f, ...) {
  char name[512]; snprintf(name, sizeof name, "%s/rumble.log", getenv("PAD_DIR") ? getenv("PAD_DIR") : "/tmp");
  FILE *o = fopen(name, "a"); if (!o) return;
  va_list a; va_start(a, f); vfprintf(o, f, a); va_end(a); fclose(o);
}
#define OPEN(NAME) int NAME(const char *p, int flags, ...) { \
  static int (*real)(const char *, int, ...); if (!real) real = dlsym(RTLD_NEXT, #NAME); \
  va_list a; va_start(a, flags); int mode = va_arg(a, int); va_end(a); \
  if (pad_of_path(p) >= 0) flags = (flags & ~O_ACCMODE) | O_RDWR | O_NONBLOCK; \
  return real(p, flags, mode); }
OPEN(open) OPEN(open64)
/* Each pad needs its own device number, else SDL takes them for one. */
#define STAT(NAME, TYPE) int NAME(const char *p, struct TYPE *s) { \
  static int (*real)(const char *, struct TYPE *); if (!real) real = dlsym(RTLD_NEXT, #NAME); \
  int r = real(p, s), pad = pad_of_path(p); if (!r && pad >= 0) { s->st_mode = S_IFCHR | 0660; s->st_rdev = makedev(13, 154 + pad); } return r; }
STAT(stat, stat) STAT(stat64, stat64)
#define FSTAT(NAME, TYPE) int NAME(int fd, struct TYPE *s) { \
  static int (*real)(int, struct TYPE *); if (!real) real = dlsym(RTLD_NEXT, #NAME); \
  int r = real(fd, s), pad = r ? -1 : pad_of_fd(fd); if (pad >= 0) { s->st_mode = S_IFCHR | 0660; s->st_rdev = makedev(13, 154 + pad); } return r; }
FSTAT(fstat, stat) FSTAT(fstat64, stat64)
#define SETBIT(b) do { if ((b) / 8 < size) ((unsigned char *)arg)[(b) / 8] |= 1 << ((b) % 8); } while (0)
int ioctl(int fd, unsigned long request, ...) {
  static int (*real)(int, unsigned long, ...); if (!real) real = dlsym(RTLD_NEXT, "ioctl");
  va_list a; va_start(a, request); void *arg = va_arg(a, void *); va_end(a);
  int pad = _IOC_TYPE(request) == 'E' ? pad_of_fd(fd) : -1;
  if (pad < 0) return real(fd, request, arg);
  unsigned nr = _IOC_NR(request), size = _IOC_SIZE(request);
  if (request == EVIOCGID) { struct input_id id = {BUS_USB, 0x045e, 0x028e, 0x110}; memcpy(arg, &id, sizeof id); return 0; }
  if (request == EVIOCSFF) { struct ff_effect *e = arg; if (e->id < 0) e->id = 0; if (e->id < 16) effects[pad][e->id] = *e; return 0; }
  if (request == EVIOCRMFF) { note("pad %d off\n", pad); return 0; }
  if (request == EVIOCGRAB) return 0;
  if (request == EVIOCGEFFECTS) { *(int *)arg = 16; return 0; }
  if (nr == _IOC_NR(EVIOCGNAME(0))) { int n = snprintf(arg, size, "Test pad %d", pad + 1); return n + 1; }
  if (nr >= 0x40 && nr < 0x80) { /* EVIOCGABS */
    struct input_absinfo i = {0}; int c = nr - 0x40;
    if (c == ABS_Z || c == ABS_RZ) i.maximum = 255; else if (c >= ABS_HAT0X) { i.minimum = -1; i.maximum = 1; } else { i.minimum = -32768; i.maximum = 32767; }
    memcpy(arg, &i, sizeof i); return 0; }
  if (nr >= 0x20 && nr < 0x40) { /* EVIOCGBIT */
    memset(arg, 0, size);
    if (nr == 0x20) { SETBIT(EV_SYN); SETBIT(EV_KEY); SETBIT(EV_ABS); SETBIT(EV_FF); }
    if (nr == 0x20 + EV_KEY) { int k[] = {BTN_A, BTN_B, BTN_X, BTN_Y, BTN_TL, BTN_TR, BTN_SELECT, BTN_START, BTN_MODE, BTN_THUMBL, BTN_THUMBR}; for (int n = 0; n < 11; n++) SETBIT(k[n]); }
    if (nr == 0x20 + EV_ABS) { int k[] = {ABS_X, ABS_Y, ABS_Z, ABS_RX, ABS_RY, ABS_RZ, ABS_HAT0X, ABS_HAT0Y}; for (int n = 0; n < 8; n++) SETBIT(k[n]); }
    if (nr == 0x20 + EV_FF) { SETBIT(FF_RUMBLE); SETBIT(FF_GAIN); }
    return size; }
  if (nr == 0x18 || nr == 0x09) { memset(arg, 0, size); return size; } /* keys held, properties */
  errno = EINVAL; return -1;
}
ssize_t write(int fd, const void *b, size_t n) {
  static ssize_t (*real)(int, const void *, size_t); if (!real) real = dlsym(RTLD_NEXT, "write");
  int pad = n && n % sizeof(struct input_event) == 0 ? pad_of_fd(fd) : -1;
  if (pad < 0) return real(fd, b, n);
  const struct input_event *e = b;
  if (e->type == EV_FF && e->code < 16) { struct ff_rumble_effect *r = &effects[pad][e->code].u.rumble;
    note("pad %d %s low %u high %u\n", pad, e->value ? "on" : "off", r->strong_magnitude, r->weak_magnitude); }
  return n;
}
