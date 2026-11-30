/* Minimal X11 input injector for Engine01 GUI testing under Xvfb.
 * Uses only core Xlib (no Xtst): sends synthetic motion/button/key events
 * to the root window / focused window. egui/winit process XSendEvent input.
 *
 * Usage:
 *   xinject move <x> <y>
 *   xinject click <x> <y> [button=1]
 *   xinject key <keysym>      (e.g. 0xff1b = Escape)
 * Build: gcc xinject.c -o xinject -lX11
 */
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/* XTEST via dlopen: no compile-time dependency, the runtime lib is enough
 * (XTEST injects real events; winit filters XSendEvent synthetics). */
typedef int (*xtest_fake_motion_fn)(Display *, int, int, int, unsigned long);
typedef int (*xtest_fake_button_fn)(Display *, unsigned int, int, unsigned long);
typedef int (*xtest_fake_key_fn)(Display *, unsigned int, int, unsigned long);

static xtest_fake_motion_fn XTestFakeMotionEvent;
static xtest_fake_button_fn XTestFakeButtonEvent;
static xtest_fake_key_fn XTestFakeKeyEvent;

static int load_xtest(void) {
    void *h = dlopen("libXtst.so.6", RTLD_NOW | RTLD_GLOBAL);
    if (!h) h = dlopen("libXtst.so", RTLD_NOW | RTLD_GLOBAL);
    if (!h) { fprintf(stderr, "cannot dlopen libXtst: %s\n", dlerror()); return -1; }
    XTestFakeMotionEvent = (xtest_fake_motion_fn)dlsym(h, "XTestFakeMotionEvent");
    XTestFakeButtonEvent = (xtest_fake_button_fn)dlsym(h, "XTestFakeButtonEvent");
    XTestFakeKeyEvent = (xtest_fake_key_fn)dlsym(h, "XTestFakeKeyEvent");
    if (!XTestFakeMotionEvent || !XTestFakeButtonEvent || !XTestFakeKeyEvent) {
        fprintf(stderr, "missing XTEST symbols\n");
        return -1;
    }
    return 0;
}

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: %s move x y | click x y [button] | key keysym\n", argv[0]);
        return 2;
    }
    Display *d = XOpenDisplay(NULL);
    if (!d) { fprintf(stderr, "cannot open display\n"); return 1; }
    Window root = DefaultRootWindow(d);

    if (load_xtest() != 0) { XCloseDisplay(d); return 1; }
    int screen = DefaultScreen(d);

    if (!strcmp(argv[1], "move") && argc >= 4) {
        int x = atoi(argv[2]), y = atoi(argv[3]);
        XTestFakeMotionEvent(d, screen, x, y, 0L);
        XFlush(d);
    } else if (!strcmp(argv[1], "click") && argc >= 4) {
        int x = atoi(argv[2]), y = atoi(argv[3]);
        unsigned int button = argc >= 5 ? atoi(argv[4]) : 1;
        XTestFakeMotionEvent(d, screen, x, y, 0L);
        XFlush(d);
        usleep(150 * 1000);
        XTestFakeButtonEvent(d, button, True, 0L);
        XFlush(d);
        usleep(90 * 1000);
        XTestFakeButtonEvent(d, button, False, 0L);
        XFlush(d);
    } else if (!strcmp(argv[1], "key") && argc >= 3) {
        KeySym ks = strtoul(argv[2], NULL, 0);
        KeyCode kc = XKeysymToKeycode(d, ks);
        if (kc == 0) { fprintf(stderr, "no keycode for keysym %lu\n", ks); return 1; }
        XTestFakeKeyEvent(d, kc, True, 0L);
        XFlush(d);
        usleep(60 * 1000);
        XTestFakeKeyEvent(d, kc, False, 0L);
        XFlush(d);
    } else {
        fprintf(stderr, "bad arguments\n");
        XCloseDisplay(d);
        return 2;
    }
    XCloseDisplay(d);
    return 0;
}
