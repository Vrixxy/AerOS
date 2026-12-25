/*
 * aeros-agent: the guest half of AerOS "seamless" Linux windows.
 *
 * Runs inside the X session. It publishes the list of top-level client
 * windows (position, size, title, focus) into a mailbox at the tail of the
 * shared framebuffer region (reachable by mmap'ing /dev/fb0), where the host
 * hypervisor reads it, and executes the commands the host leaves in a second
 * mailbox: close / focus a window, launch a program.
 *
 * It also keeps windows from overlapping each other on the guest screen (the
 * host shows each window as a crop of that one screen, so overlap would leak
 * a neighbour into the picture) by tiling new windows into free space.
 *
 * Clipboard mailboxes live at 0xA10000 (host->guest) and 0xA20000 (guest->host).
 *
 * Mailbox layout (all little-endian u32 unless noted) - keep in sync with
 * kernel/src/svm.rs:
 *   TABLE @ 0xA00000: magic 'AEWT', seq (odd while writing), count,
 *                     screen_w, screen_h, 3 pad, then 16 x window {
 *                     id, x, y, w, h, flags(1=viewable,2=focused), title[60],
 *                     app (hash of the spawn command that started it, 0 if none) }
 *   CMD   @ 0xA01000: magic 'AEWC', seq_host, seq_ack, pad, then a ring of 16 x
 *                     {op, a0..a3, text[128]}; slot = counter % 16
 *                     ops: 1 close(id) 2 focus(id) 3 spawn(text) 4 move(id,x,y) 5 resize(id,w,h)
 *                          8 open a file(at, total, 0, 0, a piece of "APP\nFILE")
 *   PAGES @ 0xA59000: orders for the browser's engine (struct pages_in) and,
 *                     at 0xA5A800, its reports (struct pages_out)
 *   SURF  @ 0xA60000: magic 'AESF', seq (odd while writing), count, pad, then 16 x
 *                     {id, offset, w, h, stride, frame}: each window's own pixels
 *                     (XRGB8888, `stride` pixels a row) at `offset` in the
 *                     framebuffer region, captured from its composite backing
 *                     store whenever XDamage reports a change; `frame` counts
 *                     captures. The pool starts at 16 MiB, so it only exists
 *                     when the host gives vesafb more than its 12 MiB.
 */
#define _GNU_SOURCE
#include <ctype.h>
#include <dirent.h>
#include <errno.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <time.h>
#include <X11/Xatom.h>
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/extensions/XShm.h>
#include <X11/extensions/Xcomposite.h>
#include <X11/extensions/Xdamage.h>
#include <X11/extensions/Xfixes.h>
#include <linux/fb.h>
#include <poll.h>
#include <sys/ioctl.h>
#include <sys/ipc.h>
#include <sys/shm.h>
#include <fcntl.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

#define FB_BYTES 0xC00000u
#define TABLE_OFF 0xA00000u
#define CMD_OFF 0xA01000u
#define MAGIC_TABLE 0x54574541u /* "AEWT" */
#define MAGIC_CMD 0x43574541u   /* "AEWC" */
#define MAX_WIN 16
#define MAX_POPUPS 6
#define FLAG_POPUP 4u /* a menu, drop-down or tooltip, not a window of its own */
#define CLIP_IN_OFF 0xA10000u  /* host -> guest clipboard */
#define CLIP_OUT_OFF 0xA20000u /* guest -> host clipboard */
#define CLIP_MAX 60000u
#define MAGIC_CLIP_IN 0x49434541u  /* "AECI" */
#define MAGIC_CLIP_OUT 0x4f434541u /* "AECO" */
#define CMD_SLOTS 16
#define WEB_REQ_OFF 0xA30000u /* host -> guest: page to fetch */
#define WEB_RES_OFF 0xA40000u /* guest -> host: the page as text */
#define APPS_OFF 0xA50000u    /* guest -> host: installed applications */
#define WEB_MAX 64000u
#define MAX_APPS 96
#define FLUSH_US 4000 /* least time between two pictures of a window */
#define OFFER_OFF 0xA58000u   /* guest -> host: downloaded apps, installs */
#define MAGIC_OFFER 0x464f4541u    /* "AEOF" */
#define MAGIC_WEB_REQ 0x51574541u /* "AEWQ" */
#define MAGIC_WEB_RES 0x53574541u /* "AEWS" */
#define MAGIC_APPS 0x50414541u    /* "AEAP" */
#define PAGES_IN_OFF 0xA59000u  /* host -> guest: orders for the browser's engine */
#define PAGES_OUT_OFF 0xA5A800u /* guest -> host: its reports */
#define MAGIC_PAGES_IN 0x49504541u
#define MAGIC_PAGES_OUT 0x4f504541u
#define PAGES_IN_MAX 4096
#define PAGES_OUT_MAX 22000
#define SURF_OFF 0xA60000u
#define MAGIC_SURF 0x46534541u /* "AESF" */
#define POOL_OFF 0x1000000u

/* These places are behind a screen of up to 10 MiB; behind a larger one they
 * all move up by the same amount (`fb_shift` in kernel/src/svm.rs). */
static uint32_t layout_shift;

static uint32_t shift_for(uint64_t screen_bytes) {
    uint64_t beyond = screen_bytes > TABLE_OFF ? screen_bytes - TABLE_OFF : 0;
    return (uint32_t)((beyond + 0x1FFFFF) & ~(uint64_t)0x1FFFFF);
}

struct gwin {
    uint32_t id;
    int32_t x, y;
    uint32_t w, h;
    uint32_t flags;
    char title[60];
    uint32_t app;
};

struct table {
    uint32_t magic, seq, count, screen_w, screen_h, pad[3];
    struct gwin win[MAX_WIN];
};

/* One queued command. The mailbox is a ring of CMD_SLOTS of these, so a burst
 * of launches/closes from the host is not lost to a single-slot overwrite. */
struct cmd {
    uint32_t op, a0, a1, a2, a3;
    char text[128];
};

struct cmdring {
    uint32_t magic, seq_host, seq_ack, pad;
    struct cmd slot[CMD_SLOTS];
};

/* Clipboard mailboxes. IN: the host writes len+data, then bumps seq_host; the
 * agent copies it and sets seq_ack. OUT: seqlock (odd while writing). */
struct clip_in {
    uint32_t magic, seq_host, seq_ack, len;
    char data[CLIP_MAX];
};

struct clip_out {
    uint32_t magic, seq, len, pad;
    char data[CLIP_MAX];
};

struct web_req {
    uint32_t magic, seq_host, seq_ack, cols;
    char url[512];
};

struct web_res {
    uint32_t magic, seq;
    uint32_t status; /* 0 done, 1 failed, 2 fetching */
    uint32_t len;
    char data[WEB_MAX];
};

struct app_ent {
    char name[48];
    char exec[112];
    char cat[24];
};

struct apps_tab {
    uint32_t magic, seq, count;
    uint32_t install_state; /* 0 idle, 1 installing, 2 done, 3 failed */
    struct app_ent app[MAX_APPS];
};

/* A downloaded app AerOS may ask about, and how an install goes. */
struct offer {
    uint32_t number, kind, megabytes, percent;
    uint32_t ended, good; /* installs that are over, and whether the last worked */
    char name[48];
    char file[64];
    char result[96];
};

struct offer_tab {
    uint32_t magic, seq;
    struct offer offer;
};

struct pages_in {
    uint32_t magic, seq_host, seq_ack, len;
    char data[PAGES_IN_MAX];
};

struct pages_out {
    uint32_t magic, seq, len, there; /* there: 1 while the engine is running */
    char data[PAGES_OUT_MAX];
};

static Display *dpy;
static Window root;
static int screen_wanted;
static Atom a_client_list, a_active, a_name, a_utf8, a_close, a_frame;
static Atom a_state, a_wide, a_tall, a_full, a_pid;

/* Apps started by op 3: each runs in a session of its own, whose id is its
 * first process's, with a hash of the command (the host hashes the same
 * text). A window belongs to the app whose session its process is in. */
#define SPAWNS 32
static struct { pid_t sid; uint32_t app; } spawns[SPAWNS];
static int next_spawn;
static struct { Window id; uint32_t app; } window_apps[SPAWNS];
static int next_window_app;

static uint32_t command_hash(const char *text) {
    uint32_t hash = 2166136261u;
    for (; *text; text++) {
        hash ^= (unsigned char)*text;
        hash *= 16777619u;
    }
    return hash | 1;
}

static uint32_t window_app(Window w) {
    for (int k = 0; k < SPAWNS; k++)
        if (window_apps[k].id == w) return window_apps[k].app;
    uint32_t app = 0;
    Atom type;
    int format;
    unsigned long n, after;
    unsigned char *data = NULL;
    if (XGetWindowProperty(dpy, w, a_pid, 0, 1, False, AnyPropertyType, &type, &format, &n,
                           &after, &data) == Success && data && n == 1 && format == 32) {
        char path[48], buf[512];
        snprintf(path, sizeof path, "/proc/%ld/stat", *(long *)data);
        FILE *stat = fopen(path, "r");
        if (stat) {
            size_t len = fread(buf, 1, sizeof buf - 1, stat);
            fclose(stat);
            buf[len] = 0;
            char *end = strrchr(buf, ')'), state;
            int parent, group, sid;
            if (end && sscanf(end + 1, " %c %d %d %d", &state, &parent, &group, &sid) == 4 && sid > 0)
                for (int k = 0; k < SPAWNS; k++)
                    if (spawns[k].sid == sid) app = spawns[k].app;
        }
    }
    if (data) XFree(data);
    window_apps[next_window_app % SPAWNS].id = w;
    window_apps[next_window_app % SPAWNS].app = app;
    next_window_app++;
    return app;
}

static void client_message(Window target, Window w, Atom type, long l0, long l1, long l2) {
    XEvent ev;
    memset(&ev, 0, sizeof ev);
    ev.xclient.type = ClientMessage;
    ev.xclient.window = w;
    ev.xclient.message_type = type;
    ev.xclient.format = 32;
    ev.xclient.data.l[0] = l0;
    ev.xclient.data.l[1] = l1;
    ev.xclient.data.l[2] = l2;
    XSendEvent(dpy, target, False, SubstructureRedirectMask | SubstructureNotifyMask, &ev);
}

/* AerOS has its own frame and maximize button. A window that maximizes itself
 * would fill the guest's screen, which AerOS takes for a full-screen film or
 * game: it goes back to its own size. Real full screen stays. */
static void unmaximize(Window w) {
    Atom type;
    int fmt, maximized = 0, full = 0;
    unsigned long n = 0, after;
    unsigned char *data = NULL;
    if (XGetWindowProperty(dpy, w, a_state, 0, 16, False, XA_ATOM, &type, &fmt, &n, &after, &data) ==
            Success &&
        data && fmt == 32) {
        for (unsigned long i = 0; i < n; i++) {
            Atom state = ((Atom *)data)[i];
            maximized |= state == a_wide || state == a_tall;
            full |= state == a_full;
        }
    }
    if (data) XFree(data);
    if (maximized && !full) client_message(root, w, a_state, 0, (long)a_wide, (long)a_tall);
}

static void read_title(Window w, char *out, size_t cap) {
    Atom type;
    int fmt;
    unsigned long n, after;
    unsigned char *data = NULL;
    out[0] = 0;
    if (XGetWindowProperty(dpy, w, a_name, 0, 32, False, a_utf8, &type, &fmt, &n, &after, &data) ==
            Success &&
        data && n > 0) {
        snprintf(out, cap, "%s", (char *)data);
    } else {
        char *name = NULL;
        if (XFetchName(dpy, w, &name) && name) {
            snprintf(out, cap, "%s", name);
            XFree(name);
        }
    }
    if (data) XFree(data);
}

static int overlaps(const struct gwin *a, int x, int y, unsigned w, unsigned h) {
    return x < a->x + (int)a->w && a->x < x + (int)w && y < a->y + (int)a->h && a->y < y + (int)h;
}

/* First free spot (row-major, 8 px grid) for a w x h window among `others`;
 * returns 0 (and (0,0)) when there is none. */
static int find_slot(const struct gwin *others, int n, unsigned w, unsigned h, int sw, int sh,
                     int *ox, int *oy) {
    for (int y = 0; y + (int)h <= sh; y += 8) {
        for (int x = 0; x + (int)w <= sw; x += 8) {
            int free_spot = 1;
            for (int i = 0; i < n && free_spot; i++)
                if (overlaps(&others[i], x, y, w, h)) free_spot = 0;
            if (free_spot) {
                *ox = x;
                *oy = y;
                return 1;
            }
        }
    }
    *ox = 0;
    *oy = 0;
    return 0;
}

static int window_gone(Window w) {
    XWindowAttributes at;
    return !XGetWindowAttributes(dpy, w, &at);
}

/* Goes on as a child of this process, which stays to write down how the
 * program ended: the console reaches AerOS's GUEST.LOG, so a crash leaves a
 * trace. Of the command line only its first word is written. */
static void report_end(const char *command) {
    struct timespec began, ended;
    int status = 0;
    clock_gettime(CLOCK_MONOTONIC, &began);
    signal(SIGCHLD, SIG_DFL);
    pid_t child = fork();
    if (child <= 0) return;
    while (waitpid(child, &status, 0) < 0 && errno == EINTR)
        ;
    clock_gettime(CLOCK_MONOTONIC, &ended);
    char line[128];
    int length = snprintf(line, sizeof line, "\nAEROS_LINUX_APP_END app=%.*s %s=%d after_s=%ld\n",
                          (int)strcspn(command, " "), command,
                          WIFSIGNALED(status) ? "signal" : "code",
                          WIFSIGNALED(status) ? WTERMSIG(status) : WEXITSTATUS(status),
                          (long)(ended.tv_sec - began.tv_sec));
    int console = open("/dev/console", O_WRONLY | O_NOCTTY);
    if (console >= 0 && length > 0) {
        if (length >= (int)sizeof line) length = sizeof line - 1;
        ssize_t written = write(console, line, (size_t)length);
        (void)written;
    }
    _exit(0);
}

/* The program's output goes where one can look when it fails; there is no
 * terminal here. */
static void log_output(void) {
    int log = open("/tmp/aeros-spawn.log", O_WRONLY | O_CREAT | O_APPEND, 0644);
    if (log >= 0) {
        dup2(log, 1);
        dup2(log, 2);
    }
}

static void remember_spawn(pid_t child, const char *command) {
    spawns[next_spawn % SPAWNS].sid = child;
    spawns[next_spawn % SPAWNS].app = command_hash(command);
    next_spawn++;
}

/* "APP\nFILE": starts the app with the file, which is named by its place in
 * AerOS's home folder; for the browser it can be a web address too (a file
 * is never called that, its name has no "//"). Both are arguments; no shell
 * reads them. */
static void open_file(char *text) {
    char file[1100], entry[128], command[160];
    char *inside = strchr(text, '\n');
    if (!inside) return;
    *inside++ = 0;
    for (const char *at = text; *at; at++)
        if (!isalnum((unsigned char)*at) && !strchr("._+-", *at)) return;
    int page = strcmp(text, "aeros-web") == 0 && strncmp(inside, "https://", 8) == 0;
    if (!text[0] || !inside[0] || inside[0] == '/' || (!page && strstr(inside, "..")) || strlen(text) > 100) return;
    snprintf(file, sizeof file, "%s%s", page ? "" : "/run/aeros-home/", inside);
    snprintf(entry, sizeof entry, "%s.desktop", text);
    int firefox = strcmp(text, "firefox-esr") == 0;
    if (firefox) snprintf(command, sizeof command, "aeros-firefox");
    else snprintf(command, sizeof command, "aeros-run %s", entry);
    pid_t child = fork();
    if (child > 0) remember_spawn(child, command);
    if (child == 0) {
        setsid();
        log_output();
        report_end(command);
        if (firefox) execlp("aeros-firefox", "aeros-firefox", file, (char *)NULL);
        else execlp("aeros-run", "aeros-run", entry, file, (char *)NULL);
        _exit(127);
    }
}

/* Pieces of the text for open_file, which must come in order and whole. */
static void file_piece(const struct cmd *c) {
    static char text[1024];
    static uint32_t have;
    uint32_t at = c->a0, total = c->a1;
    if (at == 0) have = 0;
    if (at != have || total >= sizeof text || at >= total) {
        have = 0;
        return;
    }
    uint32_t part = total - at > 120 ? 120 : total - at;
    memcpy(text + at, c->text, part);
    have = at + part;
    if (have < total) return;
    have = 0;
    text[total] = 0;
    if (strlen(text) == total) open_file(text);
}

static void run_command(struct cmd *c) {
    Window w = (Window)c->a0;
    switch (c->op) {
    case 1: /* close */
        client_message(root, w, a_close, 0, 2, 0);
        break;
    case 2: /* focus + raise */
        client_message(root, w, a_active, 2, 0, 0);
        XRaiseWindow(dpy, w);
        break;
    case 3: /* spawn */
        c->text[sizeof c->text - 1] = 0;
        pid_t child = fork();
        if (child > 0) remember_spawn(child, c->text);
        if (child == 0) {
            setsid();
            log_output();
            report_end(c->text);
            execl("/bin/sh", "sh", "-c", c->text, (char *)NULL);
            _exit(127);
        }
        break;
    case 4: /* move */
        if (!window_gone(w)) XMoveWindow(dpy, w, (int)c->a1, (int)c->a2);
        break;
    case 5: /* resize (a1 = width, a2 = height) */
        if (!window_gone(w)) {
            unsigned rw = c->a1 < 120 ? 120 : c->a1, rh = c->a2 < 80 ? 80 : c->a2;
            XResizeWindow(dpy, w, rw, rh);
        }
        break;
    case 6: { /* offer to install a file of the home folder (aeros-downloads) */
        c->text[sizeof c->text - 1] = 0;
        FILE *ask = fopen("/run/aeros-offer/ask.new", "w");
        if (!ask) break;
        fputs(c->text, ask);
        fclose(ask);
        rename("/run/aeros-offer/ask.new", "/run/aeros-offer/ask");
        break;
    }
    case 7: /* the whole Linux desktop is on show (a0 = 1) or not */
        screen_wanted = c->a0 == 1;
        break;
    case 8:
        file_piece(c);
        break;
    }
}

/* ---- Window surfaces ----------------------------------------------------
 * Every top-level window is redirected (XComposite, automatic: the server
 * still draws the screen), so its pixels exist even where something covers
 * it. XDamage says which part changed; that part is fetched through a shared
 * memory XImage and copied into the window's own buffer in the pool, which
 * the host shows directly instead of cropping the shared screen. */
struct surf_ent {
    uint32_t id, offset, w, h, stride, frame;
};

struct surf_tab {
    uint32_t magic, seq, count, pad;
    struct surf_ent s[MAX_WIN];
};

struct surface {
    Window win, top;
    Damage damage;
    Visual *visual;
    int depth;
    uint32_t offset, w, h, frame;
    int dx, dy; /* the window's offset inside `top` */
    int x0, y0, x1, y1; /* pending damage, window coordinates; x1 == 0: none */
};

static struct surface surfs[MAX_WIN];
static int nsurf;
static int damage_event = -1;
static int have_shm;
static int composite;
static XShmSegmentInfo shm;
static size_t shm_bytes;
static uint8_t *fbmap;
static size_t fb_len;
static int surf_changed;

static size_t surf_bytes(uint32_t w, uint32_t h) {
    return ((size_t)w * h * 4 + 4095) & ~(size_t)4095;
}

/* First free stretch of the pool that `bytes` fits in (0: none). */
static uint32_t pool_alloc(size_t bytes) {
    size_t at = POOL_OFF + layout_shift;
    for (int moved = 1; moved;) {
        moved = 0;
        for (int i = 0; i < nsurf; i++) {
            struct surface *s = &surfs[i];
            if (!s->offset) continue;
            size_t end = s->offset + surf_bytes(s->w, s->h);
            if (at < end && s->offset < at + bytes) {
                at = end;
                moved = 1;
            }
        }
    }
    return at + bytes <= fb_len ? (uint32_t)at : 0;
}

static void shm_drop(void) {
    if (!shm_bytes) return;
    XShmDetach(dpy, &shm);
    XSync(dpy, False);
    shmdt(shm.shmaddr);
    shm_bytes = 0;
}

static int shm_reserve(size_t bytes) {
    if (bytes <= shm_bytes) return 1;
    shm_drop();
    shm.shmid = shmget(IPC_PRIVATE, bytes, IPC_CREAT | 0600);
    if (shm.shmid < 0) return 0;
    shm.shmaddr = shmat(shm.shmid, NULL, 0);
    shmctl(shm.shmid, IPC_RMID, NULL);
    if (shm.shmaddr == (char *)-1) return 0;
    shm.readOnly = False;
    if (!XShmAttach(dpy, &shm)) {
        shmdt(shm.shmaddr);
        return 0;
    }
    XSync(dpy, False);
    shm_bytes = bytes;
    return 1;
}

static void surf_damage_all(struct surface *s) {
    s->x0 = 0;
    s->y0 = 0;
    s->x1 = (int)s->w;
    s->y1 = (int)s->h;
}

/* Nobody looks at the guest's own screen while AerOS shows each window by
 * itself, and painting every picture there too takes the X server most of a
 * processor. Only for the whole Linux desktop, or a window without a buffer
 * of its own, does the server do that. */
static int screen_painted = -1;

static void screen_paint(int on) {
    if (on == screen_painted || !composite) return;
    if (screen_painted >= 0)
        XCompositeUnredirectSubwindows(dpy, root, screen_painted ? CompositeRedirectAutomatic : CompositeRedirectManual);
    XCompositeRedirectSubwindows(dpy, root, on ? CompositeRedirectAutomatic : CompositeRedirectManual);
    screen_painted = on;
    for (int i = 0; i < nsurf; i++) surf_damage_all(&surfs[i]);
}

static void surfaces_init(void) {
    int event, error, major = 0, minor = 4;
    if (!XCompositeQueryExtension(dpy, &event, &error) ||
        !XCompositeQueryVersion(dpy, &major, &minor) || (major == 0 && minor < 2))
        return;
    composite = 1;
    screen_paint(0);
    if (XDamageQueryExtension(dpy, &event, &error)) damage_event = event + XDamageNotify;
    have_shm = XShmQueryExtension(dpy);
}

static Window top_level(Window w) {
    for (;;) {
        Window r, parent, *kids = NULL;
        unsigned int n;
        if (!XQueryTree(dpy, w, &r, &parent, &kids, &n)) return w;
        if (kids) XFree(kids);
        if (parent == r || parent == 0) return w;
        w = parent;
    }
}

static void surf_release(struct surface *s) {
    if (s->damage) XDamageDestroy(dpy, s->damage);
    *s = surfs[--nsurf];
    surf_changed = 1;
}

/* Brings the surfaces in line with the published window list. */
static void surfaces_sync(const struct gwin *wins, int count) {
    if (fb_len <= POOL_OFF + (size_t)layout_shift) return;
    for (int i = 0; i < nsurf;) {
        int alive = 0;
        for (int k = 0; k < count; k++)
            if ((Window)wins[k].id == surfs[i].win) alive = 1;
        if (alive) i++;
        else surf_release(&surfs[i]);
    }
    for (int k = 0; k < count; k++) {
        const struct gwin *g = &wins[k];
        struct surface *s = NULL;
        for (int i = 0; i < nsurf; i++)
            if (surfs[i].win == (Window)g->id) s = &surfs[i];
        if (!s) {
            if (nsurf == MAX_WIN) continue;
            Window top = top_level((Window)g->id);
            XWindowAttributes at;
            if (!XGetWindowAttributes(dpy, top, &at) || (at.depth != 24 && at.depth != 32)) continue;
            s = &surfs[nsurf++];
            memset(s, 0, sizeof *s);
            s->win = (Window)g->id;
            s->visual = at.visual;
            s->depth = at.depth;
            s->top = top;
            if (damage_event >= 0) s->damage = XDamageCreate(dpy, s->top, XDamageReportBoundingBox);
        }
        if (s->w != g->w || s->h != g->h || !s->offset) {
            s->offset = 0;
            s->w = g->w;
            s->h = g->h;
            s->offset = pool_alloc(surf_bytes(s->w, s->h));
            surf_damage_all(s);
            surf_changed = 1;
        }
        XWindowAttributes top;
        if (XGetWindowAttributes(dpy, s->top, &top)) {
            s->dx = g->x - top.x - top.border_width;
            s->dy = g->y - top.y - top.border_width;
        }
        if (damage_event < 0) surf_damage_all(s);
    }
    int covered = nsurf >= count;
    for (int i = 0; i < nsurf; i++)
        if (!surfs[i].offset) covered = 0;
    screen_paint(screen_wanted || !covered);
}

/* A DamageNotify (area relative to the top-level window). */
static void surface_damage(XDamageNotifyEvent *dn) {
    for (int i = 0; i < nsurf; i++) {
        struct surface *s = &surfs[i];
        if (s->top != dn->drawable) continue;
        int x0 = dn->area.x - s->dx, y0 = dn->area.y - s->dy;
        int x1 = x0 + dn->area.width, y1 = y0 + dn->area.height;
        if (x0 < 0) x0 = 0;
        if (y0 < 0) y0 = 0;
        if (x1 > (int)s->w) x1 = (int)s->w;
        if (y1 > (int)s->h) y1 = (int)s->h;
        if (x1 <= x0 || y1 <= y0) continue;
        if (s->x1 == 0) {
            s->x0 = x0, s->y0 = y0, s->x1 = x1, s->y1 = y1;
        } else {
            if (x0 < s->x0) s->x0 = x0;
            if (y0 < s->y0) s->y0 = y0;
            if (x1 > s->x1) s->x1 = x1;
            if (y1 > s->y1) s->y1 = y1;
        }
    }
}

/* Reads from the top-level's composite pixmap rather than the window: a
 * window's GetImage fails (BadMatch) whenever any of it lies off screen. */
static int capture(struct surface *s) {
    int x = s->x0, y = s->y0, w = s->x1 - s->x0, h = s->y1 - s->y0;
    Pixmap pix = XCompositeNameWindowPixmap(dpy, s->top);
    XImage *img = NULL;
    if (have_shm && shm_reserve((size_t)w * h * 4)) {
        img = XShmCreateImage(dpy, s->visual, (unsigned)s->depth, ZPixmap, shm.shmaddr, &shm,
                              (unsigned)w, (unsigned)h);
        if (img && !XShmGetImage(dpy, pix, img, s->dx + x, s->dy + y, AllPlanes)) {
            XDestroyImage(img);
            img = NULL;
        }
    }
    if (!img)
        img = XGetImage(dpy, pix, s->dx + x, s->dy + y, (unsigned)w, (unsigned)h, AllPlanes, ZPixmap);
    XFreePixmap(dpy, pix);
    if (!img) return 0;
    if (img->bits_per_pixel == 32) {
        uint8_t *dst = fbmap + s->offset + ((size_t)y * s->w + x) * 4;
        for (int row = 0; row < h; row++)
            memcpy(dst + (size_t)row * s->w * 4, img->data + (size_t)row * img->bytes_per_line,
                   (size_t)w * 4);
    }
    XDestroyImage(img);
    return 1;
}

/* Copies every damaged window's changed rectangle into its buffer, then
 * republishes the table if anything moved on. */
static int surfaces_flush(volatile struct surf_tab *tab) {
    for (int i = 0; i < nsurf; i++) {
        struct surface *s = &surfs[i];
        if (!s->offset || s->x1 == 0) continue;
        if (s->damage) XDamageSubtract(dpy, s->damage, None, None);
        if (capture(s)) {
            s->frame++;
            surf_changed = 1;
        }
        s->x1 = 0;
    }
    if (!surf_changed) return 0;
    surf_changed = 0;
    tab->seq++;
    __sync_synchronize();
    uint32_t n = 0;
    for (int i = 0; i < nsurf; i++) {
        struct surface *s = &surfs[i];
        if (!s->offset || !s->frame) continue;
        tab->s[n].id = (uint32_t)s->win;
        tab->s[n].offset = s->offset;
        tab->s[n].w = s->w;
        tab->s[n].h = s->h;
        tab->s[n].stride = s->w;
        tab->s[n].frame = s->frame;
        n++;
    }
    tab->count = n;
    __sync_synchronize();
    tab->seq++;
    return 1;
}

static int surfaces_waiting(void) {
    for (int i = 0; i < nsurf; i++)
        if (surfs[i].offset && surfs[i].x1) return 1;
    return 0;
}

/* ---- Clipboard bridge -------------------------------------------------
 * Host -> guest: the text the host leaves in the IN mailbox is made the X
 * CLIPBOARD (and PRIMARY) selection, owned by a hidden window that answers
 * SelectionRequests. Guest -> host: XFixes tells us when another client takes
 * the CLIPBOARD; we fetch it as text and publish it in the OUT mailbox. */
static Window cwin;

/* Menus and the like go past the window manager, so they are not in its list
 * of windows: the server says when one comes or goes. */
static struct gwin popups[MAX_POPUPS];
static int npopups, popups_changed;

static void popup_gone(Window w) {
    for (int i = 0; i < npopups; i++) {
        if (popups[i].id != (uint32_t)w) continue;
        memmove(&popups[i], &popups[i + 1], (size_t)(npopups - i - 1) * sizeof popups[0]);
        npopups--;
        popups_changed = 1;
        return;
    }
}

static void popup_shown(Window w) {
    XWindowAttributes at;
    popup_gone(w);
    if (npopups == MAX_POPUPS || !XGetWindowAttributes(dpy, w, &at)) return;
    if (at.map_state != IsViewable || !at.override_redirect || at.class != InputOutput) return;
    if (at.width < 4 || at.height < 4) return; /* helper windows of the toolkits */
    struct gwin *popup = &popups[npopups++];
    memset(popup, 0, sizeof *popup);
    popup->id = (uint32_t)w;
    popup->x = at.x + at.border_width;
    popup->y = at.y + at.border_width;
    popup->w = (uint32_t)at.width;
    popup->h = (uint32_t)at.height;
    popup->flags = 1 | FLAG_POPUP;
    popups_changed = 1;
}

static void popup_event(const XEvent *ev) {
    if (ev->type == MapNotify && ev->xmap.override_redirect) {
        popup_shown(ev->xmap.window);
    } else if (ev->type == UnmapNotify) {
        popup_gone(ev->xunmap.window);
    } else if (ev->type == DestroyNotify) {
        popup_gone(ev->xdestroywindow.window);
    } else if (ev->type == ConfigureNotify && ev->xconfigure.override_redirect) {
        popup_shown(ev->xconfigure.window);
    }
}
static Atom a_clipboard, a_targets, a_clip_prop;
static int xfixes_base;
static char own_text[CLIP_MAX + 1];
static size_t own_len;
static char last_pub[CLIP_MAX + 1];
static size_t last_pub_len;

static void clipboard_init(void) {
    int err;
    cwin = XCreateSimpleWindow(dpy, root, 0, 0, 1, 1, 0, 0, 0);
    a_clipboard = XInternAtom(dpy, "CLIPBOARD", False);
    a_targets = XInternAtom(dpy, "TARGETS", False);
    a_clip_prop = XInternAtom(dpy, "AEROS_CLIP", False);
    if (XFixesQueryExtension(dpy, &xfixes_base, &err))
        XFixesSelectSelectionInput(dpy, root, a_clipboard, XFixesSetSelectionOwnerNotifyMask);
}

static void serve_selection(XSelectionRequestEvent *rq) {
    XSelectionEvent reply;
    memset(&reply, 0, sizeof reply);
    reply.type = SelectionNotify;
    reply.display = rq->display;
    reply.requestor = rq->requestor;
    reply.selection = rq->selection;
    reply.target = rq->target;
    reply.property = rq->property ? rq->property : rq->target;
    reply.time = rq->time;
    if (rq->target == a_targets) {
        Atom targets[3] = {a_targets, a_utf8, XA_STRING};
        XChangeProperty(dpy, rq->requestor, reply.property, XA_ATOM, 32, PropModeReplace,
                        (unsigned char *)targets, 3);
    } else if (rq->target == a_utf8 || rq->target == XA_STRING) {
        XChangeProperty(dpy, rq->requestor, reply.property, rq->target, 8, PropModeReplace,
                        (unsigned char *)own_text, (int)own_len);
    } else {
        reply.property = None;
    }
    XSendEvent(dpy, rq->requestor, False, 0, (XEvent *)&reply);
}

static void clipboard_poll(volatile struct clip_in *in, volatile struct clip_out *out) {
    if (in->seq_host != in->seq_ack) {
        uint32_t len = in->len > CLIP_MAX ? CLIP_MAX : in->len;
        memcpy(own_text, (const void *)in->data, len);
        own_len = len;
        memcpy(last_pub, own_text, len); /* don't echo it back to the host */
        last_pub_len = len;
        in->seq_ack = in->seq_host;
        XSetSelectionOwner(dpy, a_clipboard, cwin, CurrentTime);
        XSetSelectionOwner(dpy, XA_PRIMARY, cwin, CurrentTime);
        XFlush(dpy);
    }
    while (XPending(dpy)) {
        XEvent ev;
        XNextEvent(dpy, &ev);
        if (damage_event >= 0 && ev.type == damage_event) {
            surface_damage((XDamageNotifyEvent *)&ev);
        } else if (ev.type >= CreateNotify && ev.type <= CirculateNotify) {
            popup_event(&ev);
        } else if (ev.type == SelectionRequest) {
            serve_selection(&ev.xselectionrequest);
        } else if (ev.type == xfixes_base + XFixesSelectionNotify) {
            XFixesSelectionNotifyEvent *sn = (XFixesSelectionNotifyEvent *)&ev;
            if (sn->selection == a_clipboard && sn->owner != cwin && sn->owner != None)
                XConvertSelection(dpy, a_clipboard, a_utf8, a_clip_prop, cwin, CurrentTime);
        } else if (ev.type == SelectionNotify && ev.xselection.property == a_clip_prop) {
            Atom type;
            int fmt;
            unsigned long n = 0, after;
            unsigned char *data = NULL;
            if (XGetWindowProperty(dpy, cwin, a_clip_prop, 0, CLIP_MAX / 4, True, AnyPropertyType,
                                   &type, &fmt, &n, &after, &data) == Success && data) {
                size_t len = n > CLIP_MAX ? CLIP_MAX : n;
                if (fmt == 8 && len > 0 && (len != last_pub_len || memcmp(data, last_pub, len))) {
                    memcpy(last_pub, data, len);
                    last_pub_len = len;
                    out->seq++;
                    __sync_synchronize();
                    memcpy((void *)out->data, data, len);
                    out->len = (uint32_t)len;
                    __sync_synchronize();
                    out->seq++;
                }
                XFree(data);
            }
        }
    }
}

/* ---- Web fetch ----------------------------------------------------------
 * The host's browser asks for a page by URL; w3m (with real TLS) fetches it and
 * renders it as text, which is published back for the host to draw. The
 * fetch runs as a child process and is polled, so the window table keeps
 * updating meanwhile. */
static int web_fd = -1;
static pid_t web_pid;
static size_t web_len;
static time_t web_started;
static char web_buf[WEB_MAX];

static void web_publish(volatile struct web_res *res, uint32_t status, const char *data, size_t len) {
    if (len > WEB_MAX) len = WEB_MAX;
    res->seq++;
    __sync_synchronize();
    if (len) memcpy((void *)res->data, data, len);
    res->status = status;
    res->len = (uint32_t)len;
    __sync_synchronize();
    res->seq++;
}

static void web_finish(volatile struct web_res *res, int failed, const char *note) {
    if (web_fd >= 0) close(web_fd);
    web_fd = -1;
    if (web_pid > 0) {
        kill(web_pid, SIGKILL);
        waitpid(web_pid, NULL, 0);
    }
    web_pid = 0;
    if (web_len == 0 && note) {
        snprintf(web_buf, sizeof web_buf, "%s", note);
        web_len = strlen(web_buf);
        failed = 1;
    }
    web_publish(res, failed ? 1 : 0, web_buf, web_len);
}

static void web_poll(volatile struct web_req *req, volatile struct web_res *res) {
    if (req->seq_host != req->seq_ack) {
        char url[512];
        uint32_t cols = req->cols < 40 ? 40 : req->cols > 200 ? 200 : req->cols;
        memcpy(url, (const void *)req->url, sizeof url);
        url[sizeof url - 1] = 0;
        req->seq_ack = req->seq_host;
        if (web_fd >= 0) web_finish(res, 1, NULL); /* superseded */
        int fds[2];
        if (pipe(fds) == 0) {
            pid_t pid = fork();
            if (pid == 0) {
                dup2(fds[1], 1);
                dup2(fds[1], 2);
                close(fds[0]);
                close(fds[1]);
                char colarg[16];
                snprintf(colarg, sizeof colarg, "%u", cols);
                setenv("HOME", "/tmp/home", 1);
                execl("/usr/bin/w3m", "w3m", "-dump", "-cols", colarg, "-o", "display_link_number=1", "-o", "user_agent=Mozilla/5.0 (X11; Linux x86_64) AerOS",
                      url, (char *)NULL);
                printf("This system has no web fetcher (w3m) installed.\n");
                _exit(127);
            }
            close(fds[1]);
            if (pid > 0) {
                fcntl(fds[0], F_SETFL, O_NONBLOCK);
                web_fd = fds[0];
                web_pid = pid;
                web_len = 0;
                web_started = time(NULL);
                web_publish(res, 2, "", 0);
            } else {
                close(fds[0]);
                web_publish(res, 1, "fork failed", 11);
            }
        }
    }
    if (web_fd < 0) return;
    for (int i = 0; i < 8; i++) {
        ssize_t n = read(web_fd, web_buf + web_len, WEB_MAX - web_len);
        if (n > 0) {
            web_len += (size_t)n;
            if (web_len >= WEB_MAX) break;
        } else if (n == 0) {
            web_finish(res, 0, "The page returned nothing.");
            return;
        } else {
            break; /* EAGAIN */
        }
    }
    if (web_len >= WEB_MAX) {
        web_finish(res, 0, NULL);
        return;
    }
    if (time(NULL) - web_started > 45) web_finish(res, 1, "The page took too long to load.");
}

/* ---- Installed applications ---------------------------------------------
 * The .desktop files under /usr/share/applications, as the host's store shows
 * them; rescanned when the directory changes (an install adds files). */
static struct app_ent apps_found[MAX_APPS];
static int apps_count;

static void trim(char *text) {
    size_t n = strlen(text);
    while (n && (text[n - 1] == '\n' || text[n - 1] == '\r' || text[n - 1] == ' ')) text[--n] = 0;
}

static int app_cmp(const void *a, const void *b) {
    return strcasecmp(((const struct app_ent *)a)->name, ((const struct app_ent *)b)->name);
}

static void scan_dir(const char *dirpath) {
    DIR *dir = opendir(dirpath);
    if (!dir) return;
    struct dirent *entry;
    while ((entry = readdir(dir)) && apps_count < MAX_APPS) {
        size_t len = strlen(entry->d_name);
        if (len < 9 || strcmp(entry->d_name + len - 8, ".desktop") != 0) continue;
        char path[300];
        snprintf(path, sizeof path, "%s/%s", dirpath, entry->d_name);
        FILE *file = fopen(path, "r");
        if (!file) continue;
        struct app_ent app;
        memset(&app, 0, sizeof app);
        int in_entry = 0, hidden = 0, is_app = 0, has_name = 0;
        char line[512];
        while (fgets(line, sizeof line, file)) {
            trim(line);
            if (line[0] == '[') {
                in_entry = strcmp(line, "[Desktop Entry]") == 0;
                continue;
            }
            if (!in_entry) continue;
            if (strncmp(line, "Name=", 5) == 0 && !has_name) {
                snprintf(app.name, sizeof app.name, "%s", line + 5);
                has_name = 1;
            } else if (strncmp(line, "Exec=", 5) == 0 && !app.exec[0]) {
                snprintf(app.exec, sizeof app.exec, "%s", line + 5);
            } else if (strcmp(line, "Type=Application") == 0) {
                is_app = 1;
            } else if (strcmp(line, "NoDisplay=true") == 0 || strcmp(line, "Hidden=true") == 0 ||
                       strcmp(line, "Terminal=true") == 0) {
                hidden = 1; /* command line tools (Vim, htop) are for the terminal */
            } else if (strncmp(line, "Categories=", 11) == 0) {
                if (strstr(line + 11, "Settings")) hidden = 1; /* settings dialogs are not apps */
                char *semi = strchr(line + 11, ';');
                if (semi) *semi = 0;
                snprintf(app.cat, sizeof app.cat, "%s", line + 11);
            }
        }
        fclose(file);
        if (hidden || !is_app || !has_name || !app.exec[0]) continue;
        /* Here and not in the file, which each update of Firefox replaces. */
        if (strcmp(entry->d_name, "firefox-esr.desktop") == 0) {
            snprintf(app.name, sizeof app.name, "Firefox");
            snprintf(app.exec, sizeof app.exec, "aeros-firefox");
        }
        /* AerOS's own starters know what to do (without the place for a file,
         * %u and the like); aeros-run starts the others as an ordinary user. */
        if (strncmp(app.exec, "aeros-", 6) == 0) {
            char *place = strchr(app.exec, '%');
            if (place) *place = 0;
            trim(app.exec);
        } else {
            if (strlen(entry->d_name) > sizeof app.exec - sizeof "aeros-run ") continue;
            snprintf(app.exec, sizeof app.exec, "aeros-run %.*s", (int)(sizeof app.exec - sizeof "aeros-run "),
                     entry->d_name);
        }
        int duplicate = 0;
        for (int i = 0; i < apps_count; i++)
            if (strcmp(apps_found[i].name, app.name) == 0) duplicate = 1;
        if (!duplicate) apps_found[apps_count++] = app;
    }
    closedir(dir);
}

static void scan_apps(void) {
    apps_count = 0;
    scan_dir("/usr/share/applications");
    qsort(apps_found, (size_t)apps_count, sizeof apps_found[0], app_cmp);
}

static uint32_t install_state(void) {
    FILE *file = fopen("/tmp/aeros-install.log", "r");
    if (!file) return 0;
    char line[256], last[256] = "";
    while (fgets(line, sizeof line, file)) {
        trim(line);
        if (line[0]) snprintf(last, sizeof last, "%s", line);
    }
    fclose(file);
    if (strcmp(last, "DONE") == 0) return 2;
    if (strcmp(last, "FAILED") == 0) return 3;
    return 1;
}

/* Text for the mailbox: AerOS shows it, and takes ASCII only. */
static void read_text(FILE *file, char *into, size_t size) {
    char line[256] = "";
    if (!fgets(line, sizeof line, file)) return;
    trim(line);
    snprintf(into, size, "%s", line);
}

static void read_offer(struct offer *offer) {
    FILE *file = fopen("/run/aeros-offer/current", "r");
    if (!file) return;
    if (fscanf(file, "%u %u %u ", &offer->number, &offer->kind, &offer->megabytes) == 3) {
        read_text(file, offer->name, sizeof offer->name);
        read_text(file, offer->file, sizeof offer->file);
    }
    fclose(file);
}

static void read_install(struct offer *offer) {
    FILE *file = fopen("/tmp/aeros-install.percent", "r");
    if (file) {
        if (fscanf(file, "%u", &offer->percent) != 1) offer->percent = 0;
        fclose(file);
    }
    file = fopen("/tmp/aeros-install.ended", "r");
    if (file) {
        if (fscanf(file, "%u %u", &offer->ended, &offer->good) != 2) offer->ended = 0;
        fclose(file);
    }
    file = fopen("/tmp/aeros-install.log", "r");
    if (!file) return;
    char line[256];
    while (fgets(line, sizeof line, file)) {
        trim(line);
        if (strncmp(line, "RESULT: ", 8) == 0) snprintf(offer->result, sizeof offer->result, "%s", line + 8);
    }
    fclose(file);
}

static void offer_poll(volatile struct offer_tab *tab) {
    static struct offer last;
    struct offer now;
    memset(&now, 0, sizeof now);
    read_offer(&now);
    read_install(&now);
    if (tab->seq != 0 && memcmp(&now, &last, sizeof now) == 0) return;
    last = now;
    tab->seq++;
    __sync_synchronize();
    memcpy((void *)&tab->offer, &now, sizeof now);
    __sync_synchronize();
    tab->seq++;
}

static void apps_poll(volatile struct apps_tab *tab, volatile struct offer_tab *offer_tab) {
    static time_t last_check;
    static time_t last_mtime;
    static uint32_t last_state = 99;
    time_t now = time(NULL);
    if (now == last_check) return;
    last_check = now;
    /* First, so the result is there when the state says it is over. */
    offer_poll(offer_tab);
    struct stat st;
    time_t mtime = 0;
    if (stat("/usr/share/applications", &st) == 0) mtime = st.st_mtime > st.st_ctime ? st.st_mtime : st.st_ctime;
    uint32_t state = install_state();
    if (mtime == last_mtime && state == last_state && tab->seq != 0) return;
    last_mtime = mtime;
    last_state = state;
    scan_apps();
    tab->seq++;
    __sync_synchronize();
    tab->count = (uint32_t)apps_count;
    tab->install_state = state;
    memcpy((void *)tab->app, apps_found, sizeof apps_found[0] * (size_t)apps_count);
    __sync_synchronize();
    tab->seq++;
}

/* ---- The browser's pages --------------------------------------------------
 * AerOS draws the browser, aeros-web --inside only the pages. This passes the
 * orders of one and the reports of the other on, unread. */
static void pages_publish(volatile struct pages_out *out, const char *data, size_t len, uint32_t there) {
    out->seq++;
    __sync_synchronize();
    out->len = (uint32_t)len;
    out->there = there;
    memcpy((void *)out->data, data, len);
    __sync_synchronize();
    out->seq++;
}

static void pages_poll(volatile struct pages_in *in, volatile struct pages_out *out) {
    static int line = -1;
    static long tried;
    static char data[PAGES_OUT_MAX];
    if (line < 0) {
        struct timespec ts;
        clock_gettime(CLOCK_MONOTONIC, &ts);
        long now = ts.tv_sec * 20 + ts.tv_nsec / 50000000;
        if (now == tried) return;
        tried = now;
        struct sockaddr_un at = {.sun_family = AF_UNIX, .sun_path = "/tmp/aeros-user/aeros-pages"};
        line = socket(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC | SOCK_NONBLOCK, 0);
        if (line < 0) return;
        if (connect(line, (struct sockaddr *)&at, sizeof at) != 0) {
            close(line);
            line = -1;
            return;
        }
    }
    ssize_t got;
    while ((got = recv(line, data, sizeof data, 0)) > 0) pages_publish(out, data, (size_t)got, 1);
    if (got == 0 || (errno != EAGAIN && errno != EINTR)) {
        close(line);
        line = -1;
        in->seq_ack = in->seq_host;
        pages_publish(out, "", 0, 0);
        return;
    }
    if (in->seq_ack != in->seq_host) {
        size_t len = in->len;
        if (len > PAGES_IN_MAX) len = PAGES_IN_MAX;
        memcpy(data, (const void *)in->data, len);
        if (len == 0 || send(line, data, len, MSG_NOSIGNAL) == (ssize_t)len) in->seq_ack = in->seq_host;
    }
}

/* Windows vanish between listing and inspecting them; an X error there must
 * not kill the agent (Xlib's default handler exits the process). */
static int ignore_x_error(Display *d, XErrorEvent *e) {
    (void)d;
    (void)e;
    return 0;
}

int main(void) {
    signal(SIGCHLD, SIG_IGN); /* spawned programs are reaped automatically */
    XSetErrorHandler(ignore_x_error);
    for (int tries = 0; tries < 120 && !(dpy = XOpenDisplay(NULL)); tries++) sleep(1);
    if (!dpy) return 1;
    root = DefaultRootWindow(dpy);
    a_client_list = XInternAtom(dpy, "_NET_CLIENT_LIST", False);
    a_active = XInternAtom(dpy, "_NET_ACTIVE_WINDOW", False);
    a_state = XInternAtom(dpy, "_NET_WM_STATE", False);
    a_wide = XInternAtom(dpy, "_NET_WM_STATE_MAXIMIZED_HORZ", False);
    a_tall = XInternAtom(dpy, "_NET_WM_STATE_MAXIMIZED_VERT", False);
    a_full = XInternAtom(dpy, "_NET_WM_STATE_FULLSCREEN", False);
    a_pid = XInternAtom(dpy, "_NET_WM_PID", False);
    a_name = XInternAtom(dpy, "_NET_WM_NAME", False);
    a_utf8 = XInternAtom(dpy, "UTF8_STRING", False);
    a_close = XInternAtom(dpy, "_NET_CLOSE_WINDOW", False);
    a_frame = XInternAtom(dpy, "_NET_FRAME_EXTENTS", False);
    (void)a_frame;

    int fd = open("/dev/fb0", O_RDWR);
    if (fd < 0) return 2;
    struct fb_fix_screeninfo fix;
    fb_len = FB_BYTES;
    struct fb_var_screeninfo var;
    if (ioctl(fd, FBIOGET_FSCREENINFO, &fix) == 0) {
        if (fix.smem_len > FB_BYTES) fb_len = fix.smem_len;
        if (ioctl(fd, FBIOGET_VSCREENINFO, &var) == 0)
            layout_shift = shift_for((uint64_t)fix.line_length * var.yres);
    }
    if (fb_len < SURF_OFF + (size_t)layout_shift + sizeof(struct surf_tab)) return 4;
    uint8_t *map = mmap(NULL, fb_len, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (map == MAP_FAILED) return 3;
    fbmap = map;
    volatile struct table *tab = (volatile struct table *)(map + TABLE_OFF + layout_shift);
    volatile struct cmdring *ring = (volatile struct cmdring *)(map + CMD_OFF + layout_shift);
    volatile struct clip_in *clip_in = (volatile struct clip_in *)(map + CLIP_IN_OFF + layout_shift);
    volatile struct clip_out *clip_out = (volatile struct clip_out *)(map + CLIP_OUT_OFF + layout_shift);
    tab->magic = MAGIC_TABLE;
    tab->seq = 0;
    ring->magic = MAGIC_CMD;
    ring->seq_ack = ring->seq_host;
    clip_in->magic = MAGIC_CLIP_IN;
    clip_in->seq_ack = clip_in->seq_host;
    clip_out->magic = MAGIC_CLIP_OUT;
    clip_out->seq = 0;
    clipboard_init();
    XSelectInput(dpy, root, SubstructureNotifyMask);
    volatile struct surf_tab *surf_tab = (volatile struct surf_tab *)(map + SURF_OFF + layout_shift);
    surf_tab->seq = 0;
    surf_tab->count = 0;
    surf_tab->magic = MAGIC_SURF;
    surfaces_init();
    volatile struct web_req *web_req = (volatile struct web_req *)(map + WEB_REQ_OFF + layout_shift);
    volatile struct web_res *web_res = (volatile struct web_res *)(map + WEB_RES_OFF + layout_shift);
    volatile struct apps_tab *apps_tab = (volatile struct apps_tab *)(map + APPS_OFF + layout_shift);
    web_req->magic = MAGIC_WEB_REQ;
    web_req->seq_ack = web_req->seq_host;
    web_res->magic = MAGIC_WEB_RES;
    web_res->seq = 0;
    apps_tab->magic = MAGIC_APPS;
    apps_tab->seq = 0;
    volatile struct offer_tab *offer_tab = (volatile struct offer_tab *)(map + OFFER_OFF + layout_shift);
    offer_tab->seq = 0;
    offer_tab->magic = MAGIC_OFFER;

    volatile struct pages_in *pages_in = (volatile struct pages_in *)(map + PAGES_IN_OFF + layout_shift);
    volatile struct pages_out *pages_out = (volatile struct pages_out *)(map + PAGES_OUT_OFF + layout_shift);
    pages_in->seq_ack = pages_in->seq_host;
    pages_in->magic = MAGIC_PAGES_IN;
    pages_out->seq = 0;
    pages_out->len = pages_out->there = 0;
    pages_out->magic = MAGIC_PAGES_OUT;

    XWindowAttributes rootat;
    XGetWindowAttributes(dpy, root, &rootat);
    int sw = rootat.width, sh = rootat.height;

    struct gwin placed[MAX_WIN];
    int nplaced = 0;
    struct gwin last[MAX_WIN];
    int last_count = -1;
    long last_flush_us = 0, last_scan_ms = 0;

    for (;;) {
        /* Drain the command ring; a host that got ahead by more than the ring
         * holds loses the oldest commands, never the newest. */
        uint32_t pending = ring->seq_host - ring->seq_ack;
        if (pending > CMD_SLOTS) ring->seq_ack = ring->seq_host - CMD_SLOTS;
        while (ring->seq_ack != ring->seq_host) {
            struct cmd local;
            memcpy(&local, (const void *)&ring->slot[ring->seq_ack % CMD_SLOTS], sizeof local);
            run_command(&local);
            ring->seq_ack++;
        }
        clipboard_poll(clip_in, clip_out);
        pages_poll(pages_in, pages_out);
        struct timespec ts;
        clock_gettime(CLOCK_MONOTONIC, &ts);
        long now_us = ts.tv_sec * 1000000L + ts.tv_nsec / 1000L, now_ms = now_us / 1000;
        /* At once when a picture is ready, but not for every small piece. */
        long since = now_us - last_flush_us;
        if (since >= FLUSH_US && surfaces_flush(surf_tab)) last_flush_us = now_us;
        /* The window list, web and app polls need a dozen round trips each;
         * 20 times a second is plenty for them. Damage wakes the loop early. */
        if (now_ms - last_scan_ms < 50 && !popups_changed) {
            XFlush(dpy);
            struct pollfd pfd = {ConnectionNumber(dpy), POLLIN, 0};
            long rest = surfaces_waiting() && since < FLUSH_US ? FLUSH_US - since : 8000;
            struct timespec wait = {0, rest * 1000};
            if (!XPending(dpy)) ppoll(&pfd, 1, &wait, NULL);
            continue;
        }
        last_scan_ms = now_ms;
        web_poll(web_req, web_res);
        apps_poll(apps_tab, offer_tab);

        Atom type;
        int fmt;
        unsigned long n = 0, after;
        unsigned char *data = NULL;
        Window active = 0;
        if (XGetWindowProperty(dpy, root, a_active, 0, 1, False, XA_WINDOW, &type, &fmt, &n, &after,
                               &data) == Success && data && n == 1)
            active = *(Window *)data;
        if (data) XFree(data);
        data = NULL;

        struct gwin now[MAX_WIN];
        int count = 0;
        if (XGetWindowProperty(dpy, root, a_client_list, 0, 64, False, XA_WINDOW, &type, &fmt, &n,
                               &after, &data) == Success && data) {
            Window *list = (Window *)data;
            for (unsigned long i = 0; i < n && count < MAX_WIN; i++) {
                XWindowAttributes at;
                if (!XGetWindowAttributes(dpy, list[i], &at) || at.map_state != IsViewable) continue;
                struct gwin g;
                memset(&g, 0, sizeof g);
                g.id = (uint32_t)list[i];
                Window child;
                int rx = 0, ry = 0;
                XTranslateCoordinates(dpy, list[i], root, 0, 0, &rx, &ry, &child);
                g.x = rx;
                g.y = ry;
                g.w = at.width;
                g.h = at.height;
                g.flags = 1 | (list[i] == active ? 2 : 0);
                unmaximize(list[i]);
                read_title(list[i], g.title, sizeof g.title);
                g.app = window_app(list[i]);
                now[count++] = g;
            }
        }
        if (data) XFree(data);

        /* Tile windows we haven't placed yet, and clamp oversize ones. */
        int is_known[MAX_WIN];
        for (int i = 0; i < count; i++) {
            is_known[i] = 0;
            for (int j = 0; j < nplaced; j++)
                if (placed[j].id == now[i].id) is_known[i] = 1;
        }
        for (int i = 0; i < count; i++) {
            if (is_known[i]) continue;
            /* The size its makers gave it, in AerOS's screen scale (1.5 on
             * many-pixel screens, as aeros-run sets the text): no larger
             * than 85% of the screen's width and 77% of its height, which is
             * the space above the dock. */
            unsigned w = now[i].w, h = now[i].h;
            if (sw >= 2400 && w < (unsigned)sw * 55 / 100 && h < (unsigned)sh * 70 / 100) {
                w = w * 3 / 2;
                h = h * 3 / 2;
            }
            /* A main window that is already big (an editor like GIMP) gets
             * most of the screen; dialogs keep their own size. */
            Window parent;
            if (!XGetTransientForHint(dpy, (Window)now[i].id, &parent)
                && (w >= (unsigned)sw * 45 / 100 || h >= (unsigned)sh * 45 / 100)) {
                if (w < (unsigned)sw * 80 / 100) w = (unsigned)sw * 80 / 100;
                if (h < (unsigned)sh * 77 / 100) h = (unsigned)sh * 77 / 100;
            }
            if (w > (unsigned)sw * 85 / 100) w = (unsigned)sw * 85 / 100;
            if (h > (unsigned)sh * 77 / 100) h = (unsigned)sh * 77 / 100;
            /* Space already taken: every window that is placed (or was placed
             * earlier in this pass). */
            struct gwin others[MAX_WIN];
            int no = 0;
            for (int j = 0; j < count; j++)
                if (j != i && (is_known[j] || j < i)) others[no++] = now[j];
            int nx = 0, ny = 0;
            if (!find_slot(others, no, w, h, sw, sh, &nx, &ny)) {
                /* No free spot: it opens over the others at its own size,
                 * near the middle, a step down-right per window there. */
                int step = 48 * (no % 6) - 120;
                nx = ((int)sw - (int)w) / 2 + step;
                ny = ((int)sh - (int)h) / 2 + step;
                if (nx > (int)sw - (int)w) nx = (int)sw - (int)w;
                if (ny > (int)sh - (int)h) ny = (int)sh - (int)h;
                if (nx < 0) nx = 0;
                if (ny < 0) ny = 0;
            }
            XMoveResizeWindow(dpy, (Window)now[i].id, nx, ny, w, h);
            now[i].x = nx;
            now[i].y = ny;
            now[i].w = w;
            now[i].h = h;
            if (nplaced < MAX_WIN) placed[nplaced++] = now[i];
        }
        /* Forget windows that are gone. */
        for (int j = 0; j < nplaced;) {
            int alive = 0;
            for (int i = 0; i < count; i++)
                if (now[i].id == placed[j].id) alive = 1;
            if (alive) j++;
            else placed[j] = placed[--nplaced];
        }

        /* Publish only when something changed: every republish bumps the
         * sequence number, which the host reads as "the screen changed" and
         * answers with a full repaint - doing that 16 times a second for an
         * unchanged window list would starve the guest of CPU. */
        for (int i = 0; i < npopups && count < MAX_WIN; i++) now[count++] = popups[i];
        popups_changed = 0;
        if (count != last_count || memcmp(now, last, (size_t)count * sizeof now[0]) != 0) {
            tab->seq++; /* odd: writing */
            __sync_synchronize();
            tab->screen_w = sw;
            tab->screen_h = sh;
            tab->count = count;
            for (int i = 0; i < count; i++) memcpy((void *)&tab->win[i], &now[i], sizeof now[i]);
            __sync_synchronize();
            tab->seq++;
            memcpy(last, now, (size_t)count * sizeof now[0]);
            last_count = count;
        }

        surfaces_sync(now, count);
        XFlush(dpy);
    }
}
