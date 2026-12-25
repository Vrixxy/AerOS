/*
 * aeros-media: tells AerOS which song a Linux music app is playing, for the
 * music island at the top of the screen.
 *
 *   aeros-media watch                      started (as root) with the apps
 *   aeros-media playpause|next|previous    the island's buttons
 *
 * Apps describe what they play on the session bus (MPRIS). `watch` opens its
 * page of the shared framebuffer region, gives up root, and then keeps this
 * record there (little-endian, `kernel/src/svm.rs` reads it):
 *
 *   0xA70000: magic 'AEMU', seq (odd while writing), state (0 nothing,
 *             1 playing, 2 paused), song number, 1 if there is a cover,
 *             3 pad, title[96], artist[96];
 *             at +4096 the cover, 256 x 256 XRGB8888
 *
 * Only music counts: browsers and films stay out of the island.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <gdk-pixbuf/gdk-pixbuf.h>
#include <gio/gio.h>
#include <grp.h>
#include <linux/fb.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/file.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

#define TABLE_OFF 0xA00000u
#define MEDIA_OFF 0xA70000u
#define MEDIA_BYTES 0x41000u
#define COVER_AT 4096u
#define COVER 256
#define MAGIC_MEDIA 0x554d4541u /* "AEMU" */
#define USER 1000
#define PLAYERS 12
#define RUNTIME "/tmp/aeros-user"
#define CURRENT RUNTIME "/media-player"
#define COVER_FILE RUNTIME "/media-cover"
#define PREFIX "org.mpris.MediaPlayer2."
#define PATH "/org/mpris/MediaPlayer2"
#define PLAYER "org.mpris.MediaPlayer2.Player"

struct record {
    uint32_t magic, seq, state, number, cover, pad[3];
    char title[96], artist[96];
};

struct song {
    char player[128], title[96], artist[96], cover[512];
    uint32_t state;
};

static GDBusConnection *bus;
static GMainLoop *loop;
static uint8_t *page;
static struct song shown;
static uint32_t number;
static guint refresh_soon;

/* As in aeros-agent.c. */
static uint32_t shift_for(uint64_t screen_bytes) {
    uint64_t beyond = screen_bytes > TABLE_OFF ? screen_bytes - TABLE_OFF : 0;
    return (uint32_t)((beyond + 0x1FFFFF) & ~(uint64_t)0x1FFFFF);
}

static int open_page(void) {
    int fd = open("/dev/fb0", O_RDWR | O_CLOEXEC);
    struct fb_fix_screeninfo fix;
    struct fb_var_screeninfo var;
    if (fd < 0 || ioctl(fd, FBIOGET_FSCREENINFO, &fix) || ioctl(fd, FBIOGET_VSCREENINFO, &var)) return 0;
    uint32_t at = MEDIA_OFF + shift_for((uint64_t)fix.line_length * var.yres);
    if ((uint64_t)at + MEDIA_BYTES > fix.smem_len) return 0;
    void *map = mmap(NULL, MEDIA_BYTES, PROT_READ | PROT_WRITE, MAP_SHARED, fd, at);
    close(fd);
    if (map == MAP_FAILED) return 0;
    page = map;
    return 1;
}

static int give_up_root(void) {
    return getuid() != 0 || (setgroups(0, NULL) == 0 && setgid(USER) == 0 && setuid(USER) == 0);
}

static void write_begin(volatile struct record *out) {
    out->seq |= 1;
    __sync_synchronize();
}

static void write_end(volatile struct record *out) {
    __sync_synchronize();
    out->seq++;
}

/* Titles and names in the plain letters AerOS's screen font has: "Beyonce"
 * for "Beyonc\u00e9". */
static void plain_text(char *into, size_t size, const char *text) {
    char *plain = g_str_to_ascii(text ? text : "", "C");
    g_strlcpy(into, plain, size);
    g_free(plain);
}

static void publish(void) {
    volatile struct record *out = (volatile struct record *)page;
    write_begin(out);
    out->state = shown.state;
    out->number = number;
    memcpy((void *)out->title, shown.title, sizeof shown.title);
    memcpy((void *)out->artist, shown.artist, sizeof shown.artist);
    write_end(out);
}

static void show_cover(GdkPixbuf *picture) {
    volatile struct record *out = (volatile struct record *)page;
    write_begin(out);
    out->cover = 0;
    if (picture) {
        int w = gdk_pixbuf_get_width(picture), h = gdk_pixbuf_get_height(picture);
        int stride = gdk_pixbuf_get_rowstride(picture), channels = gdk_pixbuf_get_n_channels(picture);
        const guint8 *from = gdk_pixbuf_read_pixels(picture);
        uint32_t *to = (uint32_t *)(page + COVER_AT);
        for (int y = 0; y < COVER; y++)
            for (int x = 0; x < COVER; x++) {
                const guint8 *p = from + (y * h / COVER) * stride + (x * w / COVER) * channels;
                to[y * COVER + x] = (uint32_t)p[0] << 16 | (uint32_t)p[1] << 8 | p[2];
            }
        out->cover = 1;
    }
    write_end(out);
}

/* The middle square of a picture file. */
static void load_cover(const char *file) {
    int w = 0, h = 0;
    GdkPixbuf *picture = NULL;
    if (gdk_pixbuf_get_file_info(file, &w, &h) && w > 0 && h > 0 && w <= 8192 && h <= 8192) {
        int wide = w > h ? COVER * w / h : COVER, tall = h > w ? COVER * h / w : COVER;
        if (wide <= 4 * COVER && tall <= 4 * COVER)
            picture = gdk_pixbuf_new_from_file_at_scale(file, wide, tall, FALSE, NULL);
    }
    GdkPixbuf *square = NULL;
    if (picture && gdk_pixbuf_get_width(picture) >= COVER && gdk_pixbuf_get_height(picture) >= COVER)
        square = gdk_pixbuf_new_subpixbuf(picture, (gdk_pixbuf_get_width(picture) - COVER) / 2,
                                          (gdk_pixbuf_get_height(picture) - COVER) / 2, COVER, COVER);
    show_cover(square);
    if (square) g_object_unref(square);
    if (picture) g_object_unref(picture);
}

static void cover_fetched(GObject *process, GAsyncResult *result, gpointer address) {
    /* Unless another song came on meanwhile. */
    if (g_subprocess_wait_check_finish(G_SUBPROCESS(process), result, NULL) && !strcmp(address, shown.cover))
        load_cover(COVER_FILE);
    g_free(address);
}

static void find_cover(void) {
    show_cover(NULL);
    if (g_str_has_prefix(shown.cover, "file://")) {
        char *file = g_filename_from_uri(shown.cover, NULL, NULL);
        if (file) load_cover(file);
        g_free(file);
    } else if (g_str_has_prefix(shown.cover, "https://")) {
        const char *argv[] = {"curl", "-sfL", "--proto", "=https", "--proto-redir", "=https", "-m", "15",
                              "--max-filesize", "4000000", "-o", COVER_FILE, "--", shown.cover, NULL};
        GSubprocess *fetch = g_subprocess_newv(argv, G_SUBPROCESS_FLAGS_STDERR_SILENCE, NULL);
        if (fetch) {
            g_subprocess_wait_check_async(fetch, NULL, cover_fetched, g_strdup(shown.cover));
            g_object_unref(fetch);
        }
    }
}

static GVariant *call(const char *name, const char *path, const char *face, const char *method, GVariant *args,
                      const char *type) {
    return g_dbus_connection_call_sync(bus, name, path, face, method, args, type ? G_VARIANT_TYPE(type) : NULL,
                                       G_DBUS_CALL_FLAGS_NO_AUTO_START, 700, NULL, NULL);
}

static int is_browser(const char *player) {
    static const char *const names[] = {"firefox", "chromium", "chrome", "brave", "edge", "vivaldi",
                                        "opera", "epiphany", "plasma-browser", "webkit"};
    for (size_t i = 0; i < G_N_ELEMENTS(names); i++)
        if (g_str_has_prefix(player, names[i])) return 1;
    return 0;
}

static int is_song_file(const char *url) {
    static const char *const ends[] = {".mp3", ".flac", ".ogg", ".opus", ".m4a", ".wav", ".aac", ".wma"};
    for (size_t i = 0; url && i < G_N_ELEMENTS(ends); i++) {
        size_t have = strlen(url), want = strlen(ends[i]);
        if (have > want && !g_ascii_strcasecmp(url + have - want, ends[i])) return 1;
    }
    return 0;
}

/* What `player` is playing; 0 if that is nothing, or not music. */
static int read_song(const char *player, struct song *song) {
    memset(song, 0, sizeof *song);
    GVariant *reply = call(player, PATH, "org.freedesktop.DBus.Properties", "GetAll",
                           g_variant_new("(s)", PLAYER), "(a{sv})");
    if (!reply) return 0;
    GVariant *all = g_variant_get_child_value(reply, 0);
    const char *status = "", *title = NULL, *album = NULL, *url = NULL, *cover = NULL;
    char *artists = NULL;
    g_variant_lookup(all, "PlaybackStatus", "&s", &status);
    song->state = !strcmp(status, "Playing") ? 1 : !strcmp(status, "Paused") ? 2 : 0;
    GVariant *about = g_variant_lookup_value(all, "Metadata", G_VARIANT_TYPE_VARDICT);
    if (about) {
        const char **names = NULL;
        g_variant_lookup(about, "xesam:title", "&s", &title);
        g_variant_lookup(about, "xesam:album", "&s", &album);
        g_variant_lookup(about, "xesam:url", "&s", &url);
        g_variant_lookup(about, "mpris:artUrl", "&s", &cover);
        if (g_variant_lookup(about, "xesam:artist", "^a&s", &names)) {
            artists = g_strjoinv(", ", (char **)names);
            g_free(names);
        }
    }
    g_strlcpy(song->player, player, sizeof song->player);
    plain_text(song->title, sizeof song->title, title);
    plain_text(song->artist, sizeof song->artist, artists && *artists ? artists : album);
    if (cover && strlen(cover) < sizeof song->cover) g_strlcpy(song->cover, cover, sizeof song->cover);
    const char *name = player + strlen(PREFIX);
    int music = g_str_has_prefix(name, "spotify") || (artists && *artists) || (album && *album) || is_song_file(url);
    music = music && !is_browser(name) && song->state && song->title[0];
    if (about) g_variant_unref(about);
    g_free(artists);
    g_variant_unref(all);
    g_variant_unref(reply);
    return music;
}

/* Looks at every player: a playing one wins, else the one shown last. */
static gboolean refresh(gpointer unused) {
    (void)unused;
    refresh_soon = 0;
    struct song best, song;
    memset(&best, 0, sizeof best);
    GVariant *reply = call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "ListNames",
                           NULL, "(as)");
    if (reply) {
        GVariantIter *names;
        const char *name;
        int seen = 0;
        g_variant_get(reply, "(as)", &names);
        while (g_variant_iter_next(names, "&s", &name) && seen < PLAYERS) {
            if (!g_str_has_prefix(name, PREFIX) || strlen(name) >= sizeof song.player) continue;
            seen++;
            if (!read_song(name, &song)) continue;
            int same = !strcmp(name, shown.player);
            if (!best.state || (song.state == 1 && best.state != 1) || (song.state == best.state && same)) best = song;
        }
        g_variant_iter_free(names);
        g_variant_unref(reply);
    }
    int other = strcmp(best.title, shown.title) || strcmp(best.artist, shown.artist);
    int cover = strcmp(best.cover, shown.cover);
    if (strcmp(best.player, shown.player)) g_file_set_contents(CURRENT, best.player, -1, NULL);
    shown = best;
    number += other;
    if (cover) find_cover();
    publish();
    return G_SOURCE_REMOVE;
}

/* A song that changes sends several messages: they are read once. */
static void changed(GDBusConnection *c, const char *sender, const char *path, const char *face, const char *signal,
                    GVariant *args, gpointer data) {
    (void)c, (void)sender, (void)path, (void)face, (void)signal, (void)args, (void)data;
    if (!refresh_soon) refresh_soon = g_timeout_add(60, refresh, NULL);
}

static void bus_closed(GDBusConnection *c, gboolean by_peer, GError *error, gpointer data) {
    (void)c, (void)by_peer, (void)error, (void)data;
    g_main_loop_quit(loop);
}

static GDBusConnection *connect_bus(void) {
    return g_dbus_connection_new_for_address_sync(
        "unix:path=" RUNTIME "/bus",
        G_DBUS_CONNECTION_FLAGS_AUTHENTICATION_CLIENT | G_DBUS_CONNECTION_FLAGS_MESSAGE_BUS_CONNECTION, NULL, NULL, NULL);
}

static int watch(void) {
    int lock = open("/run/aeros-media.lock", O_RDWR | O_CREAT | O_CLOEXEC, 0600);
    if (lock < 0 || flock(lock, LOCK_EX | LOCK_NB)) return 0; /* already running */
    if (!open_page()) return 1;
    volatile struct record *out = (volatile struct record *)page;
    out->seq = 0;
    out->state = 0;
    out->magic = MAGIC_MEDIA;
    if (!give_up_root()) return 1;
    umask(022);
    /* The bus comes up with the first app. */
    for (int tries = 0; !(bus = connect_bus()); tries++) {
        if (tries > 100) return 1;
        g_usleep(200000);
    }
    loop = g_main_loop_new(NULL, FALSE);
    g_dbus_connection_set_exit_on_close(bus, FALSE);
    g_signal_connect(bus, "closed", G_CALLBACK(bus_closed), NULL);
    g_dbus_connection_signal_subscribe(bus, NULL, "org.freedesktop.DBus.Properties", "PropertiesChanged", PATH, NULL,
                                       G_DBUS_SIGNAL_FLAGS_NONE, changed, NULL, NULL);
    g_dbus_connection_signal_subscribe(bus, "org.freedesktop.DBus", "org.freedesktop.DBus", "NameOwnerChanged",
                                       "/org/freedesktop/DBus", "org.mpris.MediaPlayer2",
                                       G_DBUS_SIGNAL_FLAGS_MATCH_ARG0_NAMESPACE, changed, NULL, NULL);
    refresh(NULL);
    g_main_loop_run(loop);
    memset(&shown, 0, sizeof shown);
    publish();
    return 0;
}

int main(int argc, char **argv) {
    const char *what = argc == 2 ? argv[1] : "";
    if (!strcmp(what, "watch")) return watch();
    const char *method = !strcmp(what, "playpause") ? "PlayPause"
                         : !strcmp(what, "next")    ? "Next"
                         : !strcmp(what, "previous") ? "Previous"
                                                     : NULL;
    if (!method) {
        fprintf(stderr, "usage: aeros-media watch|playpause|next|previous\n");
        return 2;
    }
    char *player = NULL;
    if (!give_up_root() || !(bus = connect_bus()) || !g_file_get_contents(CURRENT, &player, NULL, NULL)
        || !g_str_has_prefix(player, PREFIX) || !g_dbus_is_name(player))
        return 1;
    GVariant *reply = call(player, PATH, PLAYER, method, NULL, NULL);
    return reply ? 0 : 1;
}
