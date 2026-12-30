/* usblog.c : writes every USB bulk transfer of a program to the file $USBLOG, to compare the two host tools.
 * One record per transfer: 'S' (sent) or 'R' (received), length in 4 bytes, data.
 * gcc -shared -fPIC -O2 usblog.c -o usblog.so ; LD_PRELOAD=./usblog.so USBLOG=file shave12 run .. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>

struct bulk { unsigned ep, len, timeout_ms; void *data; };

int ioctl(int fd, unsigned long request, ...)
{
    static int (*real)(int, unsigned long, void *);
    static FILE *out;
    va_list list;
    va_start(list, request);
    void *arg = va_arg(list, void *);
    va_end(list);
    if (!real) real = (int (*)(int, unsigned long, void *))dlsym(RTLD_NEXT, "ioctl");
    int n = real(fd, request, arg);
    if (request == 0xC0185502 && n >= 0) {
        struct bulk *b = arg;
        if (!out && getenv("USBLOG")) out = fopen(getenv("USBLOG"), "wb");
        if (out) {
            fputc(b->ep & 0x80 ? 'R' : 'S', out);
            fwrite(&n, 4, 1, out);
            fwrite(b->data, 1, n, out);
            fflush(out);
        }
    }
    return n;
}
