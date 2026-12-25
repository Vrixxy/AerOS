/* AerOS's browser: the user's design (Figma "webbrowser") around WebKitGTK,
 * which gets its security fixes from Debian. Installed as
 * /usr/local/bin/aeros-web.
 *
 * gcc -O2 -o aeros-web aeros-web.c $(pkg-config --cflags --libs webkit2gtk-4.1) -lm
 *
 * aeros-web [ADDRESS]: a second start opens the address in the first one.
 * aeros-web --prepare: makes the ad filter, if there is a new one to make.
 * aeros-web --inside: only the pages; AerOS draws the browser around them
 * (kernel/src/desktop_web.rs) and talks to it through aeros-agent.
 *
 * Sizes are the design's pixels; K turns them into the screen's. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <gdk/gdkx.h>
#include <glib-unix.h>
#include <sys/file.h>
#include <glib/gstdio.h>
#include <math.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <unistd.h>
#include <webkit2/webkit2.h>

#define FONT "CH Dom Round, CH Dom, Inter Variable, DejaVu Sans"
#define BAR_HIGH 58.0  /* the address bar alone */
#define TABS_HIGH 42.0 /* and the tabs under it */
#define PILL_TOP 10.0
#define PILL_HIGH 38.0
#define TAB_TOP 56.0
#define TAB_HIGH 35.0
#define TAB_MOST 196.0
#define TAB_LEAST 52.0
#define MOST_TABS 200
#define MOST_ADDRESS 2048
#define MOST_HISTORY 5000
#define MOST_MARKS 1000
#define SUGGESTIONS 6
#define SEARCH "https://duckduckgo.com/?q="
#define FILTER "ads-1"
#define RULES "/usr/share/aeros/web-filters/rules.json.gz"
#define PART ".part"
#define AD_MS 50 /* what loading one ad takes, roughly */

typedef struct { double red, green, blue; } Ink;
typedef struct { double x, y, w, h; } Box;

static const Ink BACK = { 0.078, 0.078, 0.078 }, PANEL = { 0.149, 0.149, 0.149 }, TILE = { 0.235, 0.235, 0.235 },
	ICON = { 0.60, 0.60, 0.60 }, FAINT = { 0.27, 0.27, 0.27 }, MARK = { 0.482, 0.482, 0.482 },
	TEXT = { 0.94, 0.94, 0.94 }, SOFT = { 0.58, 0.58, 0.58 }, BLUE = { 0.118, 0.588, 0.941 }, OVER = { 0.2, 0.2, 0.2 };
static double K = 1;

typedef enum { START, HISTORY, MARKS, LOADS, WEB, STOPPED } Kind;

typedef struct {
	guint32 id;
	Kind kind;
	WebKitWebView *view; /* made when a page is first opened */
	char *title, *address;
	cairo_surface_t *icon;
	char *noted; /* the last address put in the history */
	gboolean secret, loading, closing;
	gboolean paused, filtered; /* paused: ads are let through here */
	gboolean failing, failed;  /* it shows why the page did not open */
	gboolean opened;           /* it has had a page */
	guint later;               /* only_a_file, waiting */
	guint looked;              /* when it was in front last, counted */
	double x, scroll;
} Tab;

typedef struct { char *address, *title; gint64 when; int times; } Visit;
typedef struct {
	WebKitDownload *load; /* NULL once it ended */
	char *path, *address;
	guint64 got, all;
	enum { RUNS, DONE, FAILED } state;
} Load;

/* What can be clicked, found again by the last drawing. */
typedef enum {
	NOTHING, BACKWARD, FORWARD, ADDRESS, SLIDERS, RELOAD, SHIELD, LOADING, TAB, TAB_CLOSE, NEW_TAB,
	GO, FORGET, REOPEN, POWER, PAUSE, ROW, ANSWER, SMALLER, LARGER, CLEAR, AGAIN
} What;
typedef struct { What what; int index; Box box; } Target;

typedef enum { NO_CARD, SHIELD_CARD, MENU_CARD, SUGGEST_CARD, ASK_CARD, FIND_CARD } Card;
enum { M_ZOOM, M_FIND, M_MARK, M_SECRET, M_MARKS, M_HISTORY, M_LOADS, M_PRINT, M_CLEAR, M_ROWS };

static struct {
	GtkWidget *window, *layers, *bar, *pages, *board, *entry, *finder, *card, *hint;
	WebKitWebContext *open, *closed; /* the usual one, and the private one */
	WebKitSettings *settings;
	WebKitUserContentFilter *filter;
	GPtrArray *tabs;              /* Tab */
	GPtrArray *visits, *marks, *loads; /* Visit, Visit, Load */
	GPtrArray *shut;              /* addresses of closed tabs */
	GPtrArray *last;              /* those open when it ended last time */
	int last_front;               /* which of them was in front */
	int now;
	GArray *targets[3];           /* of the bar, the board and the card */
	Target over;
	int over_part;
	Card shows;
	GPtrArray *found;             /* Visit: what the typed letters match */
	int chosen, matches;
	WebKitPermissionRequest *asks; /* what the question is about: this, */
	GAppInfo *helper;              /* or an app for this link */
	char *helped, *ask;
	GHashTable *allowed;           /* hosts whose ads are let through */
	gboolean typing, ads_off, sure, whole, held, sandbox;
	guint64 blocked;
	int dragged;
	double drag_from, down_x;
	char *folder, *message;
	gint64 message_until, drawn_loads;
	guint saver, tick;
	gboolean inside, leaving;
	int line;                     /* to aeros-agent, -1 without it */
	guint32 ids, done;            /* the last tab's number; the last order done */
	guint32 said, called;         /* counts of messages and of keys for AerOS */
	guint telling;
	const char *call;
	char *told;
	Kind wanted;                  /* the list AerOS shows: HISTORY, MARKS or START */
	/* AerOS's settings: */
	gboolean clean, goes_back;    /* links lose click trackers; closing shows the tab before */
	int autoplay, place;          /* 0 all, 1 without sound, 2 none; 0 after this tab, 1 first, 2 last */
	double zoom;                  /* where pages start */
	guint looks;
} app;

static Tab *tab_now(void) { return g_ptr_array_index(app.tabs, app.now); }
static void open_address(Tab *tab, const char *address);
static Tab *new_tab(const char *address, gboolean secret, gboolean show);
static void show_tab(int index);
static void show_card(Card card);
static void redraw(void);
static void save_soon(void);
static void remove_tab(int index);
static void tell_soon(void);
static void call_aeros(const char *what);

/* ------------------------------------------------------------ addresses */

/* The host of an address, without "www.". */
static char *host_of(const char *address)
{
	g_autoptr(GUri) uri = address ? g_uri_parse(address, G_URI_FLAGS_NONE, NULL) : NULL;
	const char *host = uri ? g_uri_get_host(uri) : NULL;
	if (!host) return g_strdup("");
	if (g_str_has_prefix(host, "www.")) host += 4;
	return g_strdup(host);
}

static gboolean is_web(const char *address)
{
	return address && strlen(address) <= MOST_ADDRESS
		&& (g_ascii_strncasecmp(address, "https://", 8) == 0 || g_ascii_strncasecmp(address, "http://", 7) == 0);
}

/* Addresses inside the home network have no certificate as a rule. */
static gboolean is_near(const char *host)
{
	g_autofree char *name = g_strndup(host, strcspn(host, ":/?#"));
	g_autoptr(GInetAddress) address = g_inet_address_new_from_string(name);
	if (address) return g_inet_address_get_is_site_local(address) || g_inet_address_get_is_loopback(address);
	return g_ascii_strcasecmp(name, "localhost") == 0 || g_str_has_suffix(name, ".local");
}

/* What was typed as an address: one, or a search for it. */
char *address_from(const char *typed)
{
	g_autofree char *text = g_strstrip(g_strdup(typed));
	if (!*text) return NULL;
	if (is_web(text)) return g_steal_pointer(&text);
	gboolean plain = !strpbrk(text, " \t\n\"<>\\") && strlen(text) < MOST_ADDRESS - 8;
	g_autofree char *host = g_strndup(text, strcspn(text, "/?#"));
	const char *dot = strrchr(host, '.'), *port = strrchr(host, ':');
	gboolean numbers = port && port[1] && strspn(port + 1, "0123456789") == strlen(port + 1);
	gboolean named = dot && dot > host && dot[1] && host[0] != '.' && !strstr(host, "..");
	if (port && !numbers) named = FALSE; /* mailto:, javascript: and the like */
	if (plain && (named || is_near(host))) return g_strconcat(is_near(host) ? "http://" : "https://", text, NULL);
	g_autofree char *asked = g_uri_escape_string(text, NULL, FALSE);
	return g_strconcat(SEARCH, asked, NULL);
}

/* ------------------------------------------------- history and bookmarks */

static void free_visit(gpointer data)
{
	Visit *visit = data;
	g_free(visit->address);
	g_free(visit->title);
	g_free(visit);
}

static char *file_of(const char *name) { return g_build_filename(app.folder, name, NULL); }

/* Lines of "when, times, address, title" with tabs between. */
static GPtrArray *read_visits(const char *name, guint most)
{
	GPtrArray *list = g_ptr_array_new_with_free_func(free_visit);
	g_autofree char *path = file_of(name), *text = NULL;
	if (!g_file_get_contents(path, &text, NULL, NULL)) return list;
	g_auto(GStrv) lines = g_strsplit(text, "\n", -1);
	for (char **line = lines; *line && list->len < most; line++) {
		g_auto(GStrv) parts = g_strsplit(*line, "\t", 4);
		if (g_strv_length(parts) != 4 || !is_web(parts[2]) || !g_utf8_validate(parts[3], -1, NULL)) continue;
		Visit *visit = g_new0(Visit, 1);
		visit->when = g_ascii_strtoll(parts[0], NULL, 10);
		visit->times = (int)CLAMP(g_ascii_strtoll(parts[1], NULL, 10), 1, 1000000);
		visit->address = g_strdup(parts[2]);
		visit->title = g_strdup(parts[3]);
		g_ptr_array_add(list, visit);
	}
	return list;
}

static void write_visits(const char *name, GPtrArray *list)
{
	GString *text = g_string_new(NULL);
	for (guint i = 0; i < list->len; i++) {
		Visit *visit = g_ptr_array_index(list, i);
		g_autofree char *title = g_strdelimit(g_strdup(visit->title), "\t\n\r", ' ');
		g_string_append_printf(text, "%" G_GINT64_FORMAT "\t%d\t%s\t%s\n", visit->when, visit->times, visit->address, title);
	}
	g_autofree char *path = file_of(name);
	g_autoptr(GError) error = NULL;
	if (!g_file_set_contents_full(path, text->str, (gssize)text->len, G_FILE_SET_CONTENTS_CONSISTENT, 0600, &error))
		g_warning("%s", error->message);
	g_string_free(text, TRUE);
}

static int find_visit(GPtrArray *list, const char *address)
{
	for (guint i = 0; address && i < list->len; i++)
		if (strcmp(((Visit *)g_ptr_array_index(list, i))->address, address) == 0) return (int)i;
	return -1;
}

/* The newest stand first. */
static void add_visit(GPtrArray *list, guint most, const char *address, const char *title)
{
	if (!is_web(address) || strpbrk(address, "\t\n\r")) return;
	int at = find_visit(list, address);
	Visit *visit = at >= 0 ? g_ptr_array_steal_index(list, (guint)at) : g_new0(Visit, 1);
	if (at < 0) visit->address = g_strdup(address);
	if (title && *title) {
		g_free(visit->title);
		visit->title = g_strdup(title);
	}
	if (!visit->title) visit->title = host_of(address);
	visit->when = g_get_real_time() / G_USEC_PER_SEC;
	visit->times++;
	g_ptr_array_insert(list, 0, visit);
	if (list->len > most) g_ptr_array_set_size(list, (gint)most);
	save_soon();
}

static gboolean save_now(gpointer unused)
{
	(void)unused;
	app.saver = 0;
	write_visits("history", app.visits);
	write_visits("bookmarks", app.marks);
	GString *open = g_string_new(NULL);
	for (guint i = 0; i < app.tabs->len; i++) {
		Tab *tab = g_ptr_array_index(app.tabs, i);
		if (!tab->secret && tab->kind == WEB && is_web(tab->address)) g_string_append_printf(open, "%s%s\n", (int)i == app.now ? ">" : "", tab->address);
	}
	g_autofree char *path = file_of("open");
	if (open->len || app.inside) g_file_set_contents_full(path, open->str, (gssize)open->len, G_FILE_SET_CONTENTS_CONSISTENT, 0600, NULL);
	g_string_free(open, TRUE);
	return G_SOURCE_REMOVE;
}

static void save_soon(void)
{
	if (!app.saver) app.saver = g_timeout_add_seconds(3, save_now, NULL);
}

static void read_last(void)
{
	app.last = g_ptr_array_new_with_free_func(g_free);
	g_autofree char *path = file_of("open"), *text = NULL;
	if (!g_file_get_contents(path, &text, NULL, NULL)) return;
	g_auto(GStrv) lines = g_strsplit(text, "\n", -1);
	for (char **line = lines; *line && app.last->len < 50; line++) {
		const char *address = *line + (**line == '>');
		if (!is_web(address)) continue;
		if (**line == '>') app.last_front = (int)app.last->len;
		g_ptr_array_add(app.last, g_strdup(address));
	}
}

/* What the start page offers: bookmarks, then the most used pages, a host
 * only once, then what everybody uses. */
static GPtrArray *favourites(void)
{
	static Visit known[] = {
		{ "https://duckduckgo.com/", "DuckDuckGo", 0, 0 }, { "https://www.wikipedia.org/", "Wikipedia", 0, 0 },
		{ "https://www.youtube.com/", "YouTube", 0, 0 } };
	GPtrArray *list = g_ptr_array_new();
	g_autoptr(GHashTable) hosts = g_hash_table_new_full(g_str_hash, g_str_equal, g_free, NULL);
	for (guint i = 0; i < app.marks->len && list->len < 6; i++) {
		Visit *mark = g_ptr_array_index(app.marks, i);
		g_ptr_array_add(list, mark);
		g_hash_table_add(hosts, host_of(mark->address));
	}
	while (list->len < 6) {
		Visit *best = NULL;
		for (guint i = 0; i < app.visits->len; i++) {
			Visit *visit = g_ptr_array_index(app.visits, i);
			if (visit->times < 3 || (best && visit->times <= best->times)) continue;
			g_autofree char *host = host_of(visit->address);
			if (!g_hash_table_contains(hosts, host)) best = visit;
		}
		if (!best) break;
		g_ptr_array_add(list, best);
		g_hash_table_add(hosts, host_of(best->address));
	}
	for (guint i = 0; i < G_N_ELEMENTS(known) && list->len < 3; i++) {
		g_autofree char *host = host_of(known[i].address);
		if (!g_hash_table_contains(hosts, host)) g_ptr_array_add(list, &known[i]);
	}
	return list;
}

/* --------------------------------------------------------------- drawing */

static void ink(cairo_t *cr, Ink color, double alpha) { cairo_set_source_rgba(cr, color.red, color.green, color.blue, alpha); }

static void rounded(cairo_t *cr, Box box, double radius)
{
	radius = MIN(radius, MIN(box.w, box.h) / 2);
	cairo_new_sub_path(cr);
	cairo_arc(cr, box.x + box.w - radius, box.y + radius, radius, -G_PI_2, 0);
	cairo_arc(cr, box.x + box.w - radius, box.y + box.h - radius, radius, 0, G_PI_2);
	cairo_arc(cr, box.x + radius, box.y + box.h - radius, radius, G_PI_2, G_PI);
	cairo_arc(cr, box.x + radius, box.y + radius, radius, G_PI, 3 * G_PI_2);
	cairo_close_path(cr);
}

static void fill(cairo_t *cr, Box box, double radius, Ink color, double alpha)
{
	rounded(cr, box, radius);
	ink(cr, color, alpha);
	cairo_fill(cr);
}

/* One line in `box`, `align` 0 left, 0.5 middle, 1 right; its width. */
static double write_text(cairo_t *cr, Box box, const char *text, double size, double align, Ink color)
{
	if (!text || !*text || box.w < 4) return 0;
	PangoLayout *layout = pango_cairo_create_layout(cr);
	PangoFontDescription *font = pango_font_description_from_string(FONT);
	pango_font_description_set_absolute_size(font, size * PANGO_SCALE);
	pango_layout_set_font_description(layout, font);
	pango_layout_set_single_paragraph_mode(layout, TRUE);
	pango_layout_set_ellipsize(layout, PANGO_ELLIPSIZE_END);
	pango_layout_set_width(layout, (int)(box.w * PANGO_SCALE));
	pango_layout_set_text(layout, text, -1);
	PangoRectangle area;
	pango_layout_get_extents(layout, NULL, &area);
	double wide = (double)area.width / PANGO_SCALE, high = (double)area.height / PANGO_SCALE;
	pango_layout_set_width(layout, -1);
	if (wide + 0.5 >= box.w) pango_layout_set_width(layout, (int)(box.w * PANGO_SCALE));
	ink(cr, color, 1);
	cairo_move_to(cr, box.x + MAX(0, (box.w - wide) * align), box.y + (box.h - high) / 2);
	pango_cairo_show_layout(cr, layout);
	pango_font_description_free(font);
	g_object_unref(layout);
	return wide;
}

static void lines_start(cairo_t *cr, Ink color, double width)
{
	ink(cr, color, 1);
	cairo_set_line_width(cr, width);
	cairo_set_line_cap(cr, CAIRO_LINE_CAP_ROUND);
	cairo_set_line_join(cr, CAIRO_LINE_JOIN_ROUND);
	cairo_new_path(cr);
}

static void cross(cairo_t *cr, double x, double y, double size, double width, Ink color)
{
	lines_start(cr, color, width);
	cairo_move_to(cr, x - size, y - size); cairo_line_to(cr, x + size, y + size);
	cairo_move_to(cr, x + size, y - size); cairo_line_to(cr, x - size, y + size);
	cairo_stroke(cr);
}

static void shield(cairo_t *cr, Box box)
{
	double x = box.x, y = box.y, w = box.w, h = box.h;
	cairo_new_path(cr);
	cairo_move_to(cr, x + w / 2, y);
	cairo_curve_to(cr, x + w * 0.68, y + h * 0.12, x + w * 0.85, y + h * 0.15, x + w, y + h * 0.15);
	cairo_curve_to(cr, x + w, y + h * 0.62, x + w * 0.86, y + h * 0.84, x + w / 2, y + h);
	cairo_curve_to(cr, x + w * 0.14, y + h * 0.84, x, y + h * 0.62, x, y + h * 0.15);
	cairo_curve_to(cr, x + w * 0.15, y + h * 0.15, x + w * 0.32, y + h * 0.12, x + w / 2, y);
	cairo_close_path(cr);
}

/* A page's own small picture, or the first letter of its host. */
static void draw_icon(cairo_t *cr, Box box, cairo_surface_t *icon, const char *address, const char *title)
{
	fill(cr, box, box.w * 0.32, TILE, 1);
	double inset = box.w * 0.2;
	if (icon && cairo_surface_get_type(icon) == CAIRO_SURFACE_TYPE_IMAGE && cairo_image_surface_get_width(icon) > 0) {
		double scale = (box.w - 2 * inset) / MAX(cairo_image_surface_get_width(icon), cairo_image_surface_get_height(icon));
		cairo_save(cr);
		cairo_translate(cr, box.x + inset, box.y + inset);
		cairo_scale(cr, scale, scale);
		cairo_set_source_surface(cr, icon, 0, 0);
		cairo_pattern_set_filter(cairo_get_source(cr), CAIRO_FILTER_GOOD);
		cairo_paint(cr);
		cairo_restore(cr);
		return;
	}
	g_autofree char *host = host_of(address);
	const char *name = *host ? host : title ? title : "";
	g_autofree char *letter = *name ? g_utf8_substring(name, 0, 1) : g_strdup("");
	g_autofree char *big = g_utf8_strup(letter, -1);
	write_text(cr, box, big, box.w * 0.5, 0.5, TEXT);
}

static void target(int part, What what, int index, Box box)
{
	Target made = { what, index, box };
	g_array_append_val(app.targets[part], made);
}

static gboolean is_over(int part, What what, int index)
{
	return app.over_part == part && app.over.what == what && app.over.index == index;
}

/* A round spot behind an icon the pointer is on. */
static void spot(cairo_t *cr, int part, What what, int index, Box box)
{
	target(part, what, index, box);
	if (is_over(part, what, index)) fill(cr, box, box.h, OVER, 1);
}

static gboolean tabs_shown(void) { return app.tabs->len > 1 || tab_now()->kind != START; }
static double bar_high(void) { return app.whole || app.inside ? 0 : BAR_HIGH + (tabs_shown() ? TABS_HIGH : 0); }

static Box pill_box(double wide)
{
	double w = CLAMP(wide * 0.48, 240, 640);
	return (Box){ (wide - w) / 2, PILL_TOP, w, PILL_HIGH };
}

static void draw_loading(cairo_t *cr, Box at)
{
	double part = 0;
	int running = 0;
	for (guint i = 0; i < app.loads->len; i++) {
		Load *load = g_ptr_array_index(app.loads, i);
		if (load->state != RUNS) continue;
		part += load->all ? (double)load->got / (double)load->all : 0;
		running++;
	}
	if (!app.loads->len) return;
	spot(cr, 0, LOADING, 0, at);
	double x = at.x + at.w / 2, y = at.y + at.h / 2;
	lines_start(cr, running ? BLUE : ICON, 2);
	cairo_move_to(cr, x, y - 6); cairo_line_to(cr, x, y + 4);
	cairo_move_to(cr, x - 4, y); cairo_line_to(cr, x, y + 4); cairo_line_to(cr, x + 4, y);
	cairo_stroke(cr);
	if (!running) return;
	lines_start(cr, FAINT, 2);
	cairo_arc(cr, x, y, 13, 0, 2 * G_PI);
	cairo_stroke(cr);
	lines_start(cr, BLUE, 2);
	cairo_arc(cr, x, y, 13, -G_PI_2, -G_PI_2 + 2 * G_PI * CLAMP(part / running, 0.03, 1));
	cairo_stroke(cr);
}

static gboolean draw_bar(GtkWidget *area, cairo_t *cr, gpointer unused)
{
	(void)unused;
	Tab *tab = tab_now();
	double wide = gtk_widget_get_allocated_width(area) / K;
	g_array_set_size(app.targets[0], 0);
	cairo_scale(cr, K, K);
	ink(cr, BACK, 1);
	cairo_paint(cr);

	gboolean can_back = tab->view && webkit_web_view_can_go_back(tab->view);
	gboolean can_forward = tab->view && webkit_web_view_can_go_forward(tab->view);
	for (int way = 0; way < 2; way++) {
		Box at = { 14 + way * 36, PILL_TOP + 2, 34, 34 };
		gboolean can = way ? can_forward : can_back;
		if (can) spot(cr, 0, way ? FORWARD : BACKWARD, 0, at);
		double x = at.x + 17 + (way ? 3 : -3), turn = way ? -6 : 6;
		lines_start(cr, can ? ICON : FAINT, 2.4);
		cairo_move_to(cr, x + turn, at.y + 10.5); cairo_line_to(cr, x, at.y + 17); cairo_line_to(cr, x + turn, at.y + 23.5);
		cairo_stroke(cr);
	}

	Box pill = pill_box(wide);
	fill(cr, pill, 15, tab->secret ? (Ink){ 0.19, 0.14, 0.24 } : PANEL, 1);
	target(0, ADDRESS, 0, pill);
	if (tab->loading && tab->view) {
		double part = MAX(webkit_web_view_get_estimated_load_progress(tab->view), 0.06);
		cairo_save(cr);
		rounded(cr, pill, 15);
		cairo_clip(cr);
		fill(cr, (Box){ pill.x, pill.y, pill.w * part, pill.h }, 0, (Ink){ 0.25, 0.55, 0.8 }, 0.28);
		cairo_restore(cr);
	}
	if (app.typing) {
		rounded(cr, (Box){ pill.x + 0.75, pill.y + 0.75, pill.w - 1.5, pill.h - 1.5 }, 14.5);
		lines_start(cr, BLUE, 1.5);
		rounded(cr, (Box){ pill.x + 0.75, pill.y + 0.75, pill.w - 1.5, pill.h - 1.5 }, 14.5);
		cairo_stroke(cr);
	}
	Box left = { pill.x + 5, pill.y + 4, 30, 30 }, right = { pill.x + pill.w - 35, pill.y + 4, 30, 30 };
	spot(cr, 0, SLIDERS, 0, left);
	for (int row = 0; row < 2; row++) {
		double y = left.y + 10.5 + row * 9, knob = left.x + (row ? 11 : 19);
		lines_start(cr, ICON, 2);
		cairo_move_to(cr, left.x + 7, y); cairo_line_to(cr, left.x + 23, y);
		cairo_stroke(cr);
		cairo_arc(cr, knob, y, 3.2, 0, 2 * G_PI);
		ink(cr, app.shows == MENU_CARD ? BLUE : ICON, 1);
		cairo_fill(cr);
	}
	if (tab->kind == WEB) {
		spot(cr, 0, RELOAD, 0, right);
		double x = right.x + 15, y = right.y + 15;
		if (tab->loading) {
			cross(cr, x, y, 5, 2.2, ICON);
		} else {
			lines_start(cr, ICON, 2.2);
			cairo_arc(cr, x, y, 7, -0.35, 1.72 * G_PI);
			cairo_stroke(cr);
			lines_start(cr, ICON, 2.2);
			cairo_move_to(cr, x + 6.6, y - 8); cairo_line_to(cr, x + 6.6, y - 2.6); cairo_line_to(cr, x + 1.4, y - 2.6);
			cairo_stroke(cr);
		}
	}
	if (!app.typing) {
		Box middle = { pill.x + 40, pill.y, pill.w - 80, pill.h };
		gboolean spoken = app.message && app.message_until > g_get_monotonic_time();
		if (spoken) {
			write_text(cr, middle, app.message, 13.5, 0.5, TEXT);
		} else if (tab->kind == WEB && tab->address) {
			g_autofree char *host = host_of(tab->address);
			gboolean open = g_ascii_strncasecmp(tab->address, "http://", 7) == 0 && !is_near(host);
			g_autofree char *told = open ? g_strconcat("Not private \302\267 ", host, NULL) : g_strdup(host);
			write_text(cr, middle, told, 13.5, 0.5, open ? (Ink){ 1, 0.62, 0.35 } : TEXT);
		} else {
			write_text(cr, middle, "Search or enter website name", 13.5, 0.5, SOFT);
		}
	}

	Box around = { pill.x + pill.w + 10, PILL_TOP + 2, 34, 34 };
	spot(cr, 0, SHIELD, 0, around);
	Box sign = { around.x + 8.5, around.y + 6.5, 17, 21 };
	gboolean works = app.filter && !app.ads_off && !tab->paused;
	shield(cr, sign);
	ink(cr, app.shows == SHIELD_CARD ? PANEL : works ? ICON : FAINT, 1);
	cairo_fill_preserve(cr);
	if (app.shows == SHIELD_CARD) {
		ink(cr, ICON, 1);
		cairo_set_line_width(cr, 1.4);
		cairo_stroke(cr);
	}
	cairo_new_path(cr);
	draw_loading(cr, (Box){ around.x + 38, PILL_TOP + 2, 34, 34 });

	if (tabs_shown()) {
		double each = CLAMP((wide - 28 - 44) / app.tabs->len, TAB_LEAST, TAB_MOST);
		double shift = MAX(0, (app.now + 1) * each - (wide - 72));
		cairo_save(cr);
		cairo_rectangle(cr, 10, TAB_TOP - 1, wide - 56, TAB_HIGH + 4);
		cairo_clip(cr);
		for (int i = 0; i < (int)app.tabs->len; i++) {
			Tab *one = g_ptr_array_index(app.tabs, i);
			one->x = 14 + i * each - shift;
			Box box = { one->x, TAB_TOP, each - 6, TAB_HIGH };
			if (box.x + box.w < 8 || box.x > wide - 46) continue;
			target(0, TAB, i, box);
			gboolean here = i == app.now, over = is_over(0, TAB, i) || is_over(0, TAB_CLOSE, i);
			if (here || over) fill(cr, box, 13, one->secret ? (Ink){ 0.19, 0.14, 0.24 } : PANEL, here ? 1 : 0.55);
			Box small = { box.x + 4.5, box.y + 4.5, 26, 26 };
			gboolean closes = each > 90 || here;
			if (box.w > 56 || !here) draw_icon(cr, small, one->kind == WEB ? one->icon : NULL, one->kind == WEB ? one->address : NULL, one->title);
			if (each > 90) {
				Box words = { box.x + 38, box.y, box.w - 38 - 26, box.h };
				write_text(cr, words, one->title && *one->title ? one->title : "New tab", 12.5, 0, here ? TEXT : SOFT);
			}
			if (closes) {
				Box shut = { box.x + box.w - 25, box.y + 7.5, 20, 20 };
				spot(cr, 0, TAB_CLOSE, i, shut);
				cross(cr, shut.x + 10, shut.y + 10, 3.8, 2, MARK);
			}
		}
		cairo_restore(cr);
		double end = MIN(14 + app.tabs->len * each - shift, wide - 46);
		Box plus = { end + 2, TAB_TOP + 3, 29, 29 };
		spot(cr, 0, NEW_TAB, 0, plus);
		lines_start(cr, MARK, 2.2);
		cairo_move_to(cr, plus.x + 8.5, plus.y + 14.5); cairo_line_to(cr, plus.x + 20.5, plus.y + 14.5);
		cairo_move_to(cr, plus.x + 14.5, plus.y + 8.5); cairo_line_to(cr, plus.x + 14.5, plus.y + 20.5);
		cairo_stroke(cr);
	}
	return TRUE;
}

/* The page for a new tab, and the lists that look like one. */

static void draw_start(cairo_t *cr, double wide, double high)
{
	if (tab_now()->secret) {
		write_text(cr, (Box){ 20, high * 0.3, wide - 40, 30 }, "Private tab", 20, 0.5, TEXT);
		write_text(cr, (Box){ 20, high * 0.3 + 32, wide - 40, 24 }, "Pages and cookies are forgotten when you close it. Downloads stay.", 13.5, 0.5, SOFT);
		return;
	}
	g_autoptr(GPtrArray) list = favourites();
	double w = MIN(186, (wide - 120) / 3), h = w * 0.69, gap = MIN(28, w * 0.16);
	double left = (wide - 3 * w - 2 * gap) / 2, top = MAX(24, high * 0.16);
	for (guint i = 0; i < list->len; i++) {
		Visit *visit = g_ptr_array_index(list, i);
		Box box = { left + (i % 3) * (w + gap), top + (i / 3) * (h + gap), w, h };
		target(1, GO, (int)i, box);
		fill(cr, box, 30, is_over(1, GO, (int)i) ? OVER : PANEL, 1);
		Box small = { box.x + w / 2 - 19, box.y + h * 0.2, 38, 38 };
		draw_icon(cr, small, NULL, visit->address, NULL);
		g_autofree char *host = host_of(visit->address);
		const char *name = visit->times || !visit->title ? host : visit->title;
		write_text(cr, (Box){ box.x + 12, box.y + h * 0.62, w - 24, 22 }, name, 13, 0.5, SOFT);
	}
	if (app.last->len) {
		g_autofree char *told = app.last->len == 1 ? g_strdup("Open the page from last time")
			: g_strdup_printf("Open the %u pages from last time", app.last->len);
		Box box = { wide / 2 - 140, top + 2 * (h + gap) + 14, 280, 34 };
		if (list->len <= 3) box.y -= h + gap;
		target(1, REOPEN, 0, box);
		fill(cr, box, 13, is_over(1, REOPEN, 0) ? OVER : PANEL, 1);
		write_text(cr, box, told, 13, 0.5, TEXT);
	}
}

static double draw_list(cairo_t *cr, Tab *tab, double wide, double high)
{
	double w = MIN(720, wide - 48), left = (wide - w) / 2, y = 22 - tab->scroll;
	const char *name = tab->kind == HISTORY ? "History" : tab->kind == MARKS ? "Bookmarks" : "Downloads";
	write_text(cr, (Box){ left + 8, y, w - 16, 34 }, name, 22, 0, TEXT);
	guint count = tab->kind == LOADS ? app.loads->len : tab->kind == MARKS ? app.marks->len : app.visits->len;
	y += 48;
	if (!count) {
		const char *none = tab->kind == HISTORY ? "Pages you open will be listed here." : tab->kind == MARKS
			? "Ctrl+D keeps the page you are on here." : "Files you download will be listed here.";
		write_text(cr, (Box){ left + 8, y, w - 16, 30 }, none, 14, 0, SOFT);
	}
	for (guint i = 0; i < count; i++, y += 50) {
		if (y > high || y + 50 < 0) continue;
		Box row = { left, y, w, 46 };
		target(1, ROW, (int)i, row);
		gboolean over = is_over(1, ROW, (int)i) || is_over(1, FORGET, (int)i);
		if (over) fill(cr, row, 13, PANEL, 1);
		g_autofree char *first = NULL, *second = NULL;
		if (tab->kind == LOADS) {
			Load *load = g_ptr_array_index(app.loads, count - 1 - i);
			first = load->path ? g_path_get_basename(load->path) : g_strdup("...");
			g_autofree char *got = g_format_size(load->got), *all = g_format_size(load->all);
			second = load->state == FAILED ? g_strdup("Stopped. Click to try again.")
				: load->state == DONE ? g_strdup_printf("%s, in Downloads", got)
				: load->all ? g_strdup_printf("%s of %s", got, all) : g_strdup(got);
			if (load->state == RUNS && load->all) {
				fill(cr, (Box){ left + 12, y + 43, w - 24, 2 }, 1, FAINT, 1);
				fill(cr, (Box){ left + 12, y + 43, (w - 24) * MIN(1, (double)load->got / (double)load->all), 2 }, 1, BLUE, 1);
			}
		} else {
			Visit *visit = g_ptr_array_index(tab->kind == MARKS ? app.marks : app.visits, i);
			first = g_strdup(visit->title);
			second = host_of(visit->address);
			if (tab->kind == HISTORY) {
				g_autoptr(GDateTime) when = g_date_time_new_from_unix_local(visit->when);
				g_autofree char *day = when ? g_date_time_format(when, "%e %b, %H:%M") : g_strdup("");
				write_text(cr, (Box){ left + w - 170, y, 124, 46 }, day, 12, 1, SOFT);
			}
		}
		double room = w - (tab->kind == HISTORY ? 190 : 60);
		write_text(cr, (Box){ left + 12, y + 4, room, 20 }, first, 14, 0, TEXT);
		write_text(cr, (Box){ left + 12, y + 23, room, 18 }, second, 12, 0, SOFT);
		if (over) {
			Box shut = { left + w - 36, y + 11, 24, 24 };
			spot(cr, 1, FORGET, (int)i, shut);
			cross(cr, shut.x + 12, shut.y + 12, 4.2, 2, MARK);
		}
	}
	return 22 + 48 + count * 50.0 + 24;
}

static gboolean draw_board(GtkWidget *area, cairo_t *cr, gpointer unused)
{
	(void)unused;
	Tab *tab = tab_now();
	double wide = gtk_widget_get_allocated_width(area) / K, high = gtk_widget_get_allocated_height(area) / K;
	g_array_set_size(app.targets[1], 0);
	cairo_scale(cr, K, K);
	ink(cr, BACK, 1);
	cairo_paint(cr);
	if (app.inside && tab->kind != STOPPED) {
		/* AerOS draws its own start page. */
	} else if (tab->kind == START) {
		draw_start(cr, wide, high);
	} else if (tab->kind == STOPPED) {
		write_text(cr, (Box){ 20, high * 0.3, wide - 40, 30 }, "This page stopped working", 20, 0.5, TEXT);
		write_text(cr, (Box){ 20, high * 0.3 + 32, wide - 40, 24 }, "The other tabs are not affected.", 13.5, 0.5, SOFT);
		Box again = { wide / 2 - 70, high * 0.3 + 72, 140, 36 };
		target(1, AGAIN, 0, again);
		fill(cr, again, 14, is_over(1, AGAIN, 0) ? OVER : PANEL, 1);
		write_text(cr, again, "Open it again", 13.5, 0.5, TEXT);
	} else {
		double all = draw_list(cr, tab, wide, high);
		tab->scroll = CLAMP(tab->scroll, 0, MAX(0, all - high));
	}
	return TRUE;
}

/* -------------------------------------------------- cards over the page */

static Box card_box(void)
{
	double wide = gtk_widget_get_allocated_width(app.bar) / K, page = MAX(300, gtk_widget_get_allocated_width(app.layers) / K);
	Box pill = pill_box(MAX(wide, page));
	Tab *tab = tab_now();
	switch (app.shows) {
	case SHIELD_CARD: {
		double w = 200, x = MIN(pill.x + pill.w + 27 - w / 2, page - w - 10);
		return (Box){ x, 54, w, tab->kind == WEB ? 262 : 222 };
	}
	case MENU_CARD: return (Box){ MAX(10, pill.x - 8), 54, 250, 14 + M_ROWS * 34 };
	case SUGGEST_CARD: return (Box){ pill.x, 54, pill.w, 12 + (app.found->len + 1) * 38 };
	case ASK_CARD: return (Box){ pill.x + pill.w / 2 - 190, 54, 380, 122 };
	case FIND_CARD: return (Box){ page - 320, bar_high() + 10, 300, 44 };
	default: return (Box){ 0, 0, 1, 1 };
	}
}

static void draw_power(cairo_t *cr, double x, double y, double size, Ink color)
{
	lines_start(cr, color, size * 0.16);
	cairo_arc(cr, x, y, size / 2, -G_PI_2 + 0.75, 1.5 * G_PI - 0.75);
	cairo_stroke(cr);
	lines_start(cr, color, size * 0.16);
	cairo_move_to(cr, x, y - size * 0.62); cairo_line_to(cr, x, y - size * 0.05);
	cairo_stroke(cr);
}

static const char *menu_words(int row, Tab *tab)
{
	switch (row) {
	case M_FIND: return "Find on this page";
	case M_MARK: return find_visit(app.marks, tab->address) >= 0 ? "Remove bookmark" : "Bookmark this page";
	case M_SECRET: return "New private tab";
	case M_MARKS: return "Bookmarks";
	case M_HISTORY: return "History";
	case M_LOADS: return "Downloads";
	case M_PRINT: return "Print or save as PDF";
	case M_CLEAR: return app.sure ? "Click again to clear everything" : "Clear history and cookies";
	default: return "";
	}
}

static gboolean menu_works(int row, Tab *tab)
{
	return tab->kind == WEB || (row != M_ZOOM && row != M_FIND && row != M_MARK && row != M_PRINT);
}

static gboolean draw_card(GtkWidget *area, cairo_t *cr, gpointer unused)
{
	(void)area; (void)unused;
	Tab *tab = tab_now();
	Box all = card_box();
	double w = all.w, h = all.h;
	g_array_set_size(app.targets[2], 0);
	cairo_scale(cr, K, K);
	fill(cr, (Box){ 0, 0, w, h }, 20, PANEL, 1);
	cairo_new_path(cr);
	rounded(cr, (Box){ 0.5, 0.5, w - 1, h - 1 }, 19.5);
	ink(cr, (Ink){ 1, 1, 1 }, 0.09);
	cairo_set_line_width(cr, 1);
	cairo_stroke(cr);

	if (app.shows == SHIELD_CARD) {
		gboolean works = app.filter && !app.ads_off;
		write_text(cr, (Box){ 10, 14, w - 20, 24 }, "Adblocker", 15, 0.5, TEXT);
		Box power = { w / 2 - 38, 44, 76, 76 };
		target(2, POWER, 0, power);
		if (is_over(2, POWER, 0)) fill(cr, power, 38, OVER, 1);
		draw_power(cr, w / 2, 84, 46, works ? BLUE : ICON);
		guint64 saved = app.blocked * AD_MS / 1000;
		g_autofree char *time = g_strdup_printf("%02" G_GUINT64_FORMAT ":%02" G_GUINT64_FORMAT, saved / 60, saved % 60);
		g_autofree char *count = g_strdup_printf("Blocked ads: %" G_GUINT64_FORMAT, app.blocked);
		write_text(cr, (Box){ 10, 130, w - 20, 28 }, time, 20, 0.5, TEXT);
		write_text(cr, (Box){ 10, 156, w - 20, 18 }, "saved, roughly", 11.5, 0.5, SOFT);
		write_text(cr, (Box){ 10, 182, w - 20, 24 }, app.filter ? count : "Getting the lists ready...", 14, 0.5, TEXT);
		if (tab->kind == WEB) {
			Box pause = { 16, 214, w - 32, 32 };
			target(2, PAUSE, 0, pause);
			fill(cr, pause, 12, is_over(2, PAUSE, 0) ? TILE : OVER, 1);
			write_text(cr, pause, tab->paused ? "Block ads here again" : "Allow ads on this site", 12.5, 0.5, TEXT);
		}
	} else if (app.shows == MENU_CARD) {
		for (int row = 0; row < M_ROWS; row++) {
			Box box = { 7, 7 + row * 34, w - 14, 34 };
			gboolean can = menu_works(row, tab);
			if (row == M_ZOOM) {
				g_autofree char *told = g_strdup_printf("%d%%", tab->view ? (int)lround(webkit_web_view_get_zoom_level(tab->view) * 100 / K) : 100);
				write_text(cr, (Box){ box.x + 13, box.y, 80, 34 }, "Size", 13.5, 0, can ? TEXT : MARK);
				write_text(cr, (Box){ w - 110, box.y, 60, 34 }, told, 13, 0.5, can ? TEXT : MARK);
				for (int way = 0; way < 2; way++) {
					Box step = { way ? w - 48 : w - 140, box.y + 3, 28, 28 };
					if (can) spot(cr, 2, way ? LARGER : SMALLER, 0, step);
					lines_start(cr, can ? ICON : FAINT, 2);
					cairo_move_to(cr, step.x + 9, step.y + 14); cairo_line_to(cr, step.x + 19, step.y + 14);
					if (way) { cairo_move_to(cr, step.x + 14, step.y + 9); cairo_line_to(cr, step.x + 14, step.y + 19); }
					cairo_stroke(cr);
				}
				continue;
			}
			if (can) {
				target(2, ROW, row, box);
				if (is_over(2, ROW, row)) fill(cr, box, 12, TILE, 1);
			}
			write_text(cr, (Box){ box.x + 13, box.y, box.w - 26, 34 }, menu_words(row, tab), 13.5, 0, can ? TEXT : MARK);
		}
	} else if (app.shows == SUGGEST_CARD) {
		for (guint i = 0; i <= app.found->len; i++) {
			Box box = { 6, 6 + i * 38, w - 12, 38 };
			target(2, GO, (int)i, box);
			if ((int)i == app.chosen || is_over(2, GO, (int)i)) fill(cr, box, 13, TILE, 1);
			if (!i) {
				g_autofree char *address = address_from(gtk_entry_get_text(GTK_ENTRY(app.entry)));
				gboolean search = address && g_str_has_prefix(address, SEARCH);
				g_autofree char *told = g_strconcat(search ? "Search for " : "Go to ", gtk_entry_get_text(GTK_ENTRY(app.entry)), NULL);
				write_text(cr, (Box){ 20, box.y, w - 40, 38 }, told, 13.5, 0, TEXT);
				continue;
			}
			Visit *visit = g_ptr_array_index(app.found, i - 1);
			g_autofree char *host = host_of(visit->address);
			double name = write_text(cr, (Box){ 20, box.y, w * 0.6, 38 }, visit->title, 13.5, 0, TEXT);
			write_text(cr, (Box){ 32 + name, box.y, w - 52 - name, 38 }, host, 12.5, 0, SOFT);
		}
	} else if (app.shows == ASK_CARD) {
		write_text(cr, (Box){ 18, 16, w - 36, 24 }, app.ask, 14.5, 0.5, TEXT);
		write_text(cr, (Box){ 18, 40, w - 36, 20 }, "It is only for this page, until you leave it.", 12, 0.5, SOFT);
		for (int i = 0; i < 2; i++) {
			Box box = { 18 + i * ((w - 46) / 2 + 10), 72, (w - 46) / 2, 34 };
			target(2, ANSWER, i, box);
			fill(cr, box, 13, is_over(2, ANSWER, i) ? TILE : OVER, 1);
			write_text(cr, box, i ? "Allow" : "Don't allow", 13.5, 0.5, i ? TEXT : (Ink){ 0.45, 0.75, 1 });
		}
	} else if (app.shows == FIND_CARD) {
		const char *typed = gtk_entry_get_text(GTK_ENTRY(app.finder));
		g_autofree char *told = !*typed ? g_strdup("") : app.matches ? g_strdup_printf("%d found", app.matches) : g_strdup("none");
		write_text(cr, (Box){ w - 90, 0, 74, h }, told, 12, 1, SOFT);
	}
	return TRUE;
}

/* ----------------------------------------------------- what is in front */

static void arrange(void)
{
	Tab *tab = tab_now();
	gboolean page = tab->kind == WEB && tab->view && (tab->opened || !app.inside); /* no white before it comes */
	gtk_widget_set_size_request(app.bar, -1, (int)ceil(bar_high() * K));
	gtk_widget_set_visible(app.bar, !app.whole && !app.inside);
	gtk_stack_set_visible_child(GTK_STACK(app.pages), page ? GTK_WIDGET(tab->view) : app.board);
	gtk_window_set_title(GTK_WINDOW(app.window), page && tab->title && *tab->title ? tab->title : "Browser");
	gtk_widget_set_visible(app.entry, app.typing && !app.inside);
	gtk_widget_set_visible(app.card, app.shows != NO_CARD && !app.inside);
	gtk_widget_set_visible(app.finder, app.shows == FIND_CARD && !app.inside);
	gtk_widget_queue_resize(app.layers);
	redraw();
}

static void redraw(void)
{
	tell_soon();
	gtk_widget_queue_draw(app.bar);
	gtk_widget_queue_draw(app.board);
	if (app.shows != NO_CARD) gtk_widget_queue_draw(app.card);
}

static gboolean said(gpointer unused)
{
	(void)unused;
	app.tick = 0;
	redraw();
	return G_SOURCE_REMOVE;
}

/* A short word in the address bar. */
static void say(const char *format, ...)
{
	va_list rest;
	va_start(rest, format);
	g_free(app.message);
	app.message = g_strdup_vprintf(format, rest);
	va_end(rest);
	app.said++;
	app.message_until = g_get_monotonic_time() + 4 * G_USEC_PER_SEC;
	if (app.tick) g_source_remove(app.tick);
	app.tick = g_timeout_add(4050, said, NULL);
	redraw();
}

static void answer(gboolean yes)
{
	if (app.asks) {
		if (yes) webkit_permission_request_allow(app.asks); else webkit_permission_request_deny(app.asks);
		g_clear_object(&app.asks);
	}
	if (app.helper) {
		GList *list = g_list_append(NULL, app.helped);
		if (yes && !g_app_info_launch_uris(app.helper, list, NULL, NULL)) say("%s did not open", g_app_info_get_name(app.helper));
		g_list_free(list);
		g_clear_object(&app.helper);
		g_clear_pointer(&app.helped, g_free);
	}
}

static void show_card(Card card)
{
	Card was = app.shows;
	if (was == ASK_CARD && card != ASK_CARD) answer(FALSE);
	if (was == FIND_CARD && card != FIND_CARD && tab_now()->view)
		webkit_find_controller_search_finish(webkit_web_view_get_find_controller(tab_now()->view));
	app.sure = FALSE;
	app.shows = card;
	arrange();
	if (card == FIND_CARD) {
		gtk_widget_grab_focus(app.finder);
	} else if (was == FIND_CARD && !app.typing) {
		gtk_widget_grab_focus(tab_now()->view ? GTK_WIDGET(tab_now()->view) : app.board);
	}
}

static void stop_typing(void)
{
	if (!app.typing) return;
	app.typing = FALSE;
	if (app.shows == SUGGEST_CARD) show_card(NO_CARD); else arrange();
	Tab *tab = tab_now();
	gtk_widget_grab_focus(tab->kind == WEB && tab->view ? GTK_WIDGET(tab->view) : app.board);
}

static void start_typing(void)
{
	Tab *tab = tab_now();
	if (app.inside) {
		call_aeros("address");
		return;
	}
	if (app.shows != NO_CARD) show_card(NO_CARD);
	if (!app.typing) {
		app.held = TRUE; /* no suggestions for what was already there */
		gtk_entry_set_text(GTK_ENTRY(app.entry), tab->kind == WEB && tab->address ? tab->address : "");
		app.held = FALSE;
	}
	app.typing = TRUE;
	arrange();
	gtk_widget_grab_focus(app.entry);
	gtk_editable_select_region(GTK_EDITABLE(app.entry), 0, -1);
}

/* How well a page fits the typed letters; 0 not at all. */
static int fits(Visit *visit, const char *typed, gboolean mark)
{
	g_autofree char *host = host_of(visit->address);
	g_autofree char *title = g_utf8_casefold(visit->title, -1), *address = g_utf8_casefold(visit->address, -1);
	int score = MIN(visit->times, 200) + (mark ? 200 : 0);
	if (g_str_has_prefix(host, typed)) return score + 2000;
	if (g_str_has_prefix(title, typed)) return score + 1000;
	return strstr(title, typed) || strstr(address, typed) ? score + 1 : 0;
}

static void typed(GtkEditable *entry, gpointer unused)
{
	(void)unused;
	if (app.held) return;
	g_ptr_array_set_size(app.found, 0);
	app.chosen = 0;
	g_autofree char *raw = g_strstrip(g_strdup(gtk_entry_get_text(GTK_ENTRY(entry))));
	if (!*raw) {
		show_card(NO_CARD);
		return;
	}
	g_autofree char *letters = g_utf8_casefold(raw, -1);
	int scores[SUGGESTIONS] = { 0 };
	for (int list = 0; list < 2; list++) {
		GPtrArray *from = list ? app.visits : app.marks;
		for (guint i = 0; i < from->len; i++) {
			Visit *visit = g_ptr_array_index(from, i);
			if (list && find_visit(app.found, visit->address) >= 0) continue;
			int score = fits(visit, letters, !list);
			guint at = app.found->len;
			while (at > 0 && scores[at - 1] < score) at--;
			if (!score || at >= SUGGESTIONS) continue;
			if (app.found->len == SUGGESTIONS) g_ptr_array_set_size(app.found, SUGGESTIONS - 1);
			for (guint k = SUGGESTIONS - 1; k > at; k--) scores[k] = scores[k - 1];
			scores[at] = score;
			Visit *copy = g_new0(Visit, 1);
			copy->address = g_strdup(visit->address);
			copy->title = g_strdup(visit->title);
			g_ptr_array_insert(app.found, (int)at, copy);
		}
	}
	show_card(SUGGEST_CARD);
}

static void go_to(int choice)
{
	g_autofree char *address = choice > 0 && choice <= (int)app.found->len
		? g_strdup(((Visit *)g_ptr_array_index(app.found, choice - 1))->address)
		: address_from(gtk_entry_get_text(GTK_ENTRY(app.entry)));
	Tab *tab = tab_now();
	if (address && strlen(address) > MOST_ADDRESS) {
		say("That address is too long");
		g_clear_pointer(&address, g_free);
	}
	if (address) open_address(tab, address);
	stop_typing();
}

static void entered(GtkEntry *entry, gpointer unused)
{
	(void)entry; (void)unused;
	go_to(app.shows == SUGGEST_CARD ? app.chosen : 0);
}

static gboolean entry_key(GtkWidget *entry, GdkEventKey *event, gpointer unused)
{
	(void)entry; (void)unused;
	int step = event->keyval == GDK_KEY_Down ? 1 : event->keyval == GDK_KEY_Up ? -1 : 0;
	if (event->keyval == GDK_KEY_Escape) {
		stop_typing();
		return TRUE;
	}
	if (!step || app.shows != SUGGEST_CARD) return step != 0;
	int count = (int)app.found->len + 1;
	app.chosen = (app.chosen + step + count) % count;
	redraw();
	return TRUE;
}

static gboolean entry_left(GtkWidget *entry, GdkEventFocus *event, gpointer unused)
{
	(void)entry; (void)event; (void)unused;
	/* The window losing the keyboard is not the user leaving the entry. */
	if (app.typing && gtk_window_is_active(GTK_WINDOW(app.window)) && !gtk_widget_is_focus(app.entry)) stop_typing();
	return FALSE;
}

/* ------------------------------------------------------------ the filter */

static gboolean ads_allowed(const char *address)
{
	g_autofree char *host = host_of(address);
	return *host && g_hash_table_contains(app.allowed, host);
}

/* YouTube sends its ads along with the video itself, where the filter does
 * not reach: they are taken out of the list the player gets. */
static const char VIDEO_ADS[] =
	"(()=>{const names=['adPlacements','playerAds','adSlots','adBreakHeartbeatParams'];"
	"const cut=o=>{if(o&&typeof o==='object'){for(const n of names)if(n in o)delete o[n];if(o.playerResponse)cut(o.playerResponse);"
	"if(Array.isArray(o))for(const p of o)if(p&&p.playerResponse)cut(p.playerResponse)}return o};"
	"const parse=JSON.parse;JSON.parse=function(...a){return cut(parse.apply(this,a))};"
	"const json=Response.prototype.json;Response.prototype.json=function(){return json.call(this).then(cut)};"
	"let first;Object.defineProperty(window,'ytInitialPlayerResponse',{configurable:true,get:()=>first,set:v=>{first=cut(v)}})})()";

/* WebKitGTK 2.54.5 ends any page that animates its changes (View Transitions,
 * which YouTube uses) while it draws without the graphics chip. Sites that
 * don't find the feature change at once instead. */
static const char NO_TRANSITIONS[] =
	"(()=>{delete Document.prototype.startViewTransition;"
	"const none=new CSSStyleSheet();none.replaceSync('@view-transition{navigation:none}');"
	"const last=()=>{const all=document.adoptedStyleSheets;if(all[all.length-1]!==none)"
	"document.adoptedStyleSheets=[...all].filter(sheet=>sheet!==none).concat(none)};"
	"last();addEventListener('DOMContentLoaded',last);window.navigation?.addEventListener('navigate',last)})()";

static WebKitUserScript *page_script(const char *code, const char *const *sites)
{
	return webkit_user_script_new(code, WEBKIT_USER_CONTENT_INJECT_ALL_FRAMES, WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_START, sites, NULL);
}

static void use_filter(Tab *tab, const char *address)
{
	if (!tab->view) return;
	tab->paused = ads_allowed(address);
	WebKitUserContentManager *manager = webkit_web_view_get_user_content_manager(tab->view);
	gboolean wanted = app.filter && !app.ads_off && !tab->paused;
	if (wanted == tab->filtered) return;
	tab->filtered = wanted;
	static const char *const video[] = { "https://www.youtube.com/*", "https://m.youtube.com/*", "https://www.youtube-nocookie.com/*", NULL };
	static WebKitUserScript *script;
	if (!script) script = page_script(VIDEO_ADS, video);
	if (!wanted) {
		webkit_user_content_manager_remove_all_filters(manager);
		webkit_user_content_manager_remove_script(manager, script);
		return;
	}
	webkit_user_content_manager_add_filter(manager, app.filter);
	webkit_user_content_manager_add_script(manager, script);
}

static void filter_everywhere(void)
{
	for (guint i = 0; i < app.tabs->len; i++) {
		Tab *tab = g_ptr_array_index(app.tabs, i);
		use_filter(tab, tab->address);
	}
	redraw();
}

static void save_choices(void)
{
	GString *text = g_string_new(app.ads_off ? "off\n" : "on\n");
	GHashTableIter each;
	gpointer host;
	g_hash_table_iter_init(&each, app.allowed);
	while (g_hash_table_iter_next(&each, &host, NULL)) g_string_append_printf(text, "%s\n", (char *)host);
	g_autofree char *path = file_of("ads");
	g_file_set_contents_full(path, text->str, (gssize)text->len, G_FILE_SET_CONTENTS_CONSISTENT, 0600, NULL);
	g_string_free(text, TRUE);
}

static void read_choices(void)
{
	app.allowed = g_hash_table_new_full(g_str_hash, g_str_equal, g_free, NULL);
	g_autofree char *path = file_of("ads"), *text = NULL;
	if (!g_file_get_contents(path, &text, NULL, NULL)) return;
	g_auto(GStrv) lines = g_strsplit(text, "\n", 1000);
	app.ads_off = lines[0] && strcmp(lines[0], "off") == 0;
	for (char **line = lines; *line; line++)
		if (line != lines && **line) g_hash_table_add(app.allowed, g_strdup(*line));
}

static WebKitUserContentFilterStore *filter_store(void)
{
	g_autofree char *folder = file_of("filters");
	return webkit_user_content_filter_store_new(folder);
}

/* The rules, unpacked: 24 MB of them. */
static GBytes *read_rules(GError **error)
{
	g_autoptr(GFile) file = g_file_new_for_path(RULES);
	g_autoptr(GFileInputStream) packed = g_file_read(file, NULL, error);
	if (!packed) return NULL;
	g_autoptr(GConverter) unpacker = G_CONVERTER(g_zlib_decompressor_new(G_ZLIB_COMPRESSOR_FORMAT_GZIP));
	g_autoptr(GInputStream) plain = g_converter_input_stream_new(G_INPUT_STREAM(packed), unpacker);
	g_autoptr(GOutputStream) all = g_memory_output_stream_new_resizable();
	if (g_output_stream_splice(all, plain, G_OUTPUT_STREAM_SPLICE_CLOSE_TARGET, NULL, error) < 0) return NULL;
	return g_memory_output_stream_steal_as_bytes(G_MEMORY_OUTPUT_STREAM(all));
}

/* Which rules and which engine the made filter is from. */
static char *filter_stamp(void)
{
	GStatBuf seen = { 0 };
	g_stat(RULES, &seen);
	return g_strdup_printf("%s %" G_GINT64_FORMAT " %" G_GINT64_FORMAT " %u.%u.%u\n", FILTER, (gint64)seen.st_size,
		(gint64)seen.st_mtime, webkit_get_major_version(), webkit_get_minor_version(), webkit_get_micro_version());
}

static void filter_made(GObject *store, GAsyncResult *result, gpointer loop)
{
	g_autoptr(GError) error = NULL;
	app.filter = webkit_user_content_filter_store_save_finish(WEBKIT_USER_CONTENT_FILTER_STORE(store), result, &error);
	if (app.filter) {
		g_autofree char *path = file_of("filters/made"), *stamp = filter_stamp();
		g_file_set_contents(path, stamp, -1, NULL);
	} else {
		g_warning("ad lists: %s", error->message);
	}
	if (loop) g_main_loop_quit(loop); else filter_everywhere();
}

static void make_filter(GMainLoop *loop)
{
	g_autoptr(GError) error = NULL;
	g_autoptr(GBytes) rules = read_rules(&error);
	g_autoptr(WebKitUserContentFilterStore) store = filter_store();
	if (rules) {
		webkit_user_content_filter_store_save(store, FILTER, rules, NULL, filter_made, loop);
		return;
	}
	g_warning("ad lists: %s", error->message);
	if (loop) g_main_loop_quit(loop);
}

static gboolean filter_is_new(void)
{
	g_autofree char *path = file_of("filters/made"), *stamp = filter_stamp(), *made = NULL;
	return g_file_get_contents(path, &made, NULL, NULL) && strcmp(made, stamp) == 0;
}

/* One process makes the filter: the others wait for it. The lock ends with
 * the process that has it. */
static gboolean makes_filter(void)
{
	static int lock = -1;
	g_autofree char *folder = file_of("filters"), *path = file_of("filters/lock");
	g_mkdir_with_parents(folder, 0700);
	if (lock < 0) lock = open(path, O_CREAT | O_RDWR | O_CLOEXEC | O_NOFOLLOW, 0600);
	return lock < 0 || flock(lock, LOCK_EX | LOCK_NB) == 0;
}

static void load_filter(void);

static gboolean look_for_filter(gpointer unused)
{
	(void)unused;
	if (!filter_is_new() && !makes_filter()) return G_SOURCE_CONTINUE;
	load_filter();
	return G_SOURCE_REMOVE;
}

static void filter_loaded(GObject *store, GAsyncResult *result, gpointer unused)
{
	(void)unused;
	app.filter = webkit_user_content_filter_store_load_finish(WEBKIT_USER_CONTENT_FILTER_STORE(store), result, NULL);
	if (app.filter) filter_everywhere();
	/* The old one serves until the new one is made. */
	if (app.filter && filter_is_new()) return;
	if (makes_filter()) make_filter(NULL); else g_timeout_add_seconds(1, look_for_filter, NULL);
}

static void load_filter(void)
{
	g_autoptr(WebKitUserContentFilterStore) store = filter_store();
	webkit_user_content_filter_store_load(store, FILTER, NULL, filter_loaded, NULL);
}

/* Made once, after the start of the computer (aeros-warm), so the first page
 * need not wait for it. */
static int prepare_filter(void)
{
	if (filter_is_new() || !makes_filter()) return 0;
	g_autoptr(GMainLoop) loop = g_main_loop_new(NULL, FALSE);
	make_filter(loop);
	if (!app.filter && filter_is_new()) return 0;
	g_main_loop_run(loop);
	return app.filter ? 0 : 1;
}

/* The engine tells of a stopped ad only in a page's console, which it
 * writes to the error output: that is read here, and only counted. What
 * is not from a page goes on to where it would have gone. */
static int real_errors = STDERR_FILENO;

static void console_line(const char *line, gssize length)
{
	if (g_strstr_len(line, length, "Content blocker prevented frame")) app.blocked++;
	else if (!g_strstr_len(line, length, "CONSOLE ") && write(real_errors, line, (size_t)length + 1) < 0) return;
}

static gboolean console(gint from, GIOCondition condition, gpointer unused)
{
	(void)condition; (void)unused;
	static char kept[64 * 1024];
	static gsize length;
	guint64 before = app.blocked;
	ssize_t got = read(from, kept + length, sizeof kept - length);
	if (got <= 0) return got < 0 && (errno == EAGAIN || errno == EINTR);
	char *start = kept, *end = kept + length + got;
	for (char *stop; (stop = memchr(start, '\n', (gsize)(end - start))); start = stop + 1) console_line(start, stop - start);
	length = (gsize)(end - start);
	if (length == sizeof kept) length = 0; /* a line that long is a page's own */
	memmove(kept, start, length);
	if (app.blocked != before && app.shows == SHIELD_CARD) redraw();
	return G_SOURCE_CONTINUE;
}

static void watch_console(void)
{
	int ends[2];
	if (!g_unix_open_pipe(ends, O_CLOEXEC, NULL)) return;
	real_errors = fcntl(STDERR_FILENO, F_DUPFD_CLOEXEC, 3);
	/* Never wait on our own reading: what does not fit is dropped. */
	fcntl(ends[1], F_SETFL, O_NONBLOCK);
	fcntl(ends[1], F_SETPIPE_SZ, 1 << 20);
	fcntl(ends[0], F_SETFL, O_NONBLOCK);
	dup2(ends[1], STDERR_FILENO);
	close(ends[1]);
	g_unix_fd_add(ends[0], G_IO_IN | G_IO_HUP, console, NULL);
}

/* ------------------------------------------------------------- downloads */

static void free_load(gpointer data)
{
	Load *load = data;
	if (load->load) {
		g_signal_handlers_disconnect_by_data(load->load, load);
		g_object_unref(load->load);
	}
	g_free(load->path);
	g_free(load->address);
	g_free(load);
}

/* A name that is only a name: no folders, nothing hidden, not too long. */
char *plain_name(const char *suggested)
{
	g_autofree char *valid = g_utf8_make_valid(suggested ? suggested : "", -1);
	const char *slash = strrchr(valid, '/');
	g_autofree char *name = g_strdup(slash ? slash + 1 : valid);
	for (char *c = name; *c; c++)
		if ((unsigned char)*c < 32 || *c == 127 || strchr("\\:*?\"<>|", *c)) *c = '_';
	g_strstrip(name);
	char *start = name;
	while (*start == '.' || *start == ' ') start++;
	if (!*start) return g_strdup("Download");
	if (g_utf8_strlen(start, -1) <= 120) return g_strdup(start);
	const char *dot = strrchr(start, '.');
	const char *ending = dot && strlen(dot) <= 12 ? dot : "";
	g_autofree char *front = g_utf8_substring(start, 0, 100);
	return g_strconcat(front, ending, NULL);
}

static char *free_path(const char *folder, const char *name)
{
	const char *dot = strrchr(name, '.');
	if (dot && dot - name > 4 && g_str_has_suffix(name, ".gz") && !strncmp(dot - 4, ".tar", 4)) dot -= 4;
	if (!dot || dot == name) dot = name + strlen(name);
	for (int number = 1; number < 10000; number++) {
		g_autofree char *tried = number == 1 ? g_strdup(name)
			: g_strdup_printf("%.*s (%d)%s", (int)(dot - name), name, number, dot);
		char *path = g_build_filename(folder, tried, NULL);
		if (!g_file_test(path, G_FILE_TEST_EXISTS) && !g_file_test(path, G_FILE_TEST_IS_SYMLINK)) return path;
		g_free(path);
	}
	return NULL;
}

static gboolean place_download(WebKitDownload *download, const char *suggested, Load *load)
{
	const char *folder = g_get_user_special_dir(G_USER_DIRECTORY_DOWNLOAD);
	g_autofree char *own = folder ? NULL : g_build_filename(g_get_home_dir(), "Downloads", NULL);
	if (!folder) folder = own;
	g_mkdir_with_parents(folder, 0755);
	g_autofree char *name = plain_name(suggested);
	load->path = free_path(folder, name);
	if (!load->path) {
		webkit_download_cancel(download);
		return TRUE;
	}
	/* It has its real name only once all of it is there. */
	g_autofree char *part = g_strconcat(load->path, PART, NULL);
	g_autofree char *uri = g_filename_to_uri(part, NULL, NULL);
	webkit_download_set_allow_overwrite(download, TRUE);
	webkit_download_set_destination(download, uri);
	g_autofree char *told = g_path_get_basename(load->path);
	say("Downloading %s", told);
	return TRUE;
}

static void download_grew(WebKitDownload *download, guint64 length, Load *load)
{
	(void)length;
	WebKitURIResponse *response = webkit_download_get_response(download);
	load->got = webkit_download_get_received_data_length(download);
	load->all = response ? webkit_uri_response_get_content_length(response) : 0;
	gint64 now = g_get_monotonic_time();
	if (now - app.drawn_loads < G_USEC_PER_SEC / 15) return;
	app.drawn_loads = now;
	redraw();
}

static void download_failed(WebKitDownload *download, GError *error, Load *load)
{
	(void)download;
	load->state = FAILED;
	g_autofree char *part = g_strconcat(load->path ? load->path : "", PART, NULL);
	if (load->path) g_unlink(part);
	if (g_error_matches(error, WEBKIT_DOWNLOAD_ERROR, WEBKIT_DOWNLOAD_ERROR_CANCELLED_BY_USER)) return;
	if (g_error_matches(error, WEBKIT_DOWNLOAD_ERROR, WEBKIT_DOWNLOAD_ERROR_DESTINATION))
		say("The file could not be written. Is there room left?");
	else
		say("The download stopped");
}

static guint downloads_running(void);

static void download_ended(WebKitDownload *download, Load *load)
{
	load->got = webkit_download_get_received_data_length(download);
	if (load->state == RUNS && load->path) {
		g_autofree char *part = g_strconcat(load->path, PART, NULL);
		g_autofree char *folder = g_path_get_dirname(load->path), *wanted = g_path_get_basename(load->path);
		char *path = free_path(folder, wanted); /* another file may have come meanwhile */
		load->state = path && g_rename(part, path) == 0 ? DONE : FAILED;
		g_free(load->path);
		load->path = path;
		g_autofree char *name = path ? g_path_get_basename(path) : g_strdup("The file");
		say(load->state == DONE ? "%s is in Downloads" : "%s could not be saved", name);
	}
	g_signal_handlers_disconnect_by_data(download, load);
	g_clear_object(&load->load);
	redraw();
	if (app.leaving && !downloads_running()) gtk_widget_destroy(app.window);
}

static void download_started(WebKitWebContext *context, WebKitDownload *download, gpointer unused)
{
	(void)context; (void)unused;
	Load *load = g_new0(Load, 1);
	WebKitURIRequest *request = webkit_download_get_request(download);
	load->load = g_object_ref(download);
	load->address = g_strdup(request ? webkit_uri_request_get_uri(request) : NULL);
	g_ptr_array_add(app.loads, load);
	g_signal_connect(download, "decide-destination", G_CALLBACK(place_download), load);
	g_signal_connect(download, "received-data", G_CALLBACK(download_grew), load);
	g_signal_connect(download, "failed", G_CALLBACK(download_failed), load);
	g_signal_connect(download, "finished", G_CALLBACK(download_ended), load);
	redraw();
}

static guint downloads_running(void)
{
	guint count = 0;
	for (guint i = 0; i < app.loads->len; i++) count += ((Load *)g_ptr_array_index(app.loads, i))->state == RUNS;
	return count;
}

/* ----------------------------------------------------------------- pages */

static void set_text(char **where, const char *text)
{
	char *copy = g_strdup(text);
	g_free(*where);
	*where = copy;
}

static gboolean is_page(const char *address) { return is_web(address) || (address && g_str_has_prefix(address, "file:///")); }

static void show_error(Tab *tab, const char *address, const char *title, const char *words)
{
	tab->failing = TRUE;
	g_autofree char *heading = g_markup_escape_text(title, -1), *body = g_markup_escape_text(words, -1);
	g_autofree char *link = g_markup_escape_text(address, -1);
	g_autofree char *html = g_strdup_printf(
		"<!doctype html><meta charset=utf-8><title>%s</title><style>body{background:#141414;color:#f0f0f0;"
		"font:15px 'CH Dom Round',sans-serif;display:grid;place-content:center;justify-items:center;height:92vh;margin:0 24px;"
		"text-align:center}h1{font-size:22px;font-weight:500;margin:0 0 10px}p{color:#a0a0a0;max-width:460px;line-height:1.5;"
		"margin:0 0 22px}a{background:#262626;color:#f0f0f0;text-decoration:none;border-radius:14px;padding:10px 24px}"
		"a:hover{background:#333}</style><h1>%s</h1><p>%s</p><a href=\"%s\">Try again</a>", heading, heading, body, link);
	webkit_web_view_load_alternate_html(tab->view, html, address, "about:blank");
}

static gboolean load_failed(WebKitWebView *view, WebKitLoadEvent event, const char *address, GError *error, Tab *tab)
{
	(void)view; (void)event;
	if (g_error_matches(error, WEBKIT_NETWORK_ERROR, WEBKIT_NETWORK_ERROR_CANCELLED)
		|| g_error_matches(error, WEBKIT_POLICY_ERROR, WEBKIT_POLICY_ERROR_FRAME_LOAD_INTERRUPTED_BY_POLICY_CHANGE)
		|| g_error_matches(error, WEBKIT_PLUGIN_ERROR, WEBKIT_PLUGIN_ERROR_WILL_HANDLE_LOAD)) return FALSE;
	g_autofree char *host = host_of(address);
	g_autofree char *words = NULL;
	const char *title = "This page can't be opened";
	if (error->domain == G_RESOLVER_ERROR) {
		title = "This website wasn't found";
		words = g_strdup_printf("There is no website called %s, or AerOS is not online. Check the name and the Wi-Fi.", host);
	} else if (g_error_matches(error, G_IO_ERROR, G_IO_ERROR_TIMED_OUT)) {
		words = g_strdup_printf("%s took too long to answer.", *host ? host : "It");
	} else if (g_error_matches(error, G_IO_ERROR, G_IO_ERROR_CONNECTION_REFUSED)) {
		words = g_strdup_printf("%s does not take connections right now.", *host ? host : "It");
	} else {
		words = g_strdup(error->message);
	}
	show_error(tab, address, title, words);
	return TRUE;
}

static gboolean load_unsafe(WebKitWebView *view, const char *address, GTlsCertificate *certificate, GTlsCertificateFlags flaws, Tab *tab)
{
	(void)view; (void)certificate;
	g_autofree char *host = host_of(address);
	g_autofree char *words = flaws & (G_TLS_CERTIFICATE_EXPIRED | G_TLS_CERTIFICATE_NOT_ACTIVATED)
		? g_strdup_printf("The certificate of %s is not valid today. Check that the date and time of this computer are right.", host)
		: g_strdup_printf("%s could not prove that it is really %s. Somebody on the network may be pretending to be it, so AerOS did not open it.", host, host);
	show_error(tab, address, "This connection isn't private", words);
	return TRUE;
}

/* Pages are remembered when they appear, and named once they have a title. */
static void note_page(Tab *tab)
{
	if (tab->secret || tab->failed || !is_web(tab->address)) return;
	int at = find_visit(app.visits, tab->address);
	if (at < 0 || g_strcmp0(tab->noted, tab->address) != 0) {
		add_visit(app.visits, MOST_HISTORY, tab->address, NULL);
		set_text(&tab->noted, tab->address);
		return;
	}
	Visit *visit = g_ptr_array_index(app.visits, at);
	if (tab->title && *tab->title && strcmp(visit->title, tab->title) != 0) {
		set_text(&visit->title, tab->title);
		save_soon();
	}
}

static void load_changed(WebKitWebView *view, WebKitLoadEvent event, Tab *tab)
{
	const char *address = webkit_web_view_get_uri(view);
	if (event == WEBKIT_LOAD_STARTED || event == WEBKIT_LOAD_REDIRECTED) {
		use_filter(tab, address);
		if (tab == tab_now() && app.shows == ASK_CARD) show_card(NO_CARD);
	} else if (event == WEBKIT_LOAD_COMMITTED) {
		set_text(&tab->address, address);
		tab->opened = TRUE;
		tab->failed = tab->failing;
		tab->failing = FALSE;
		note_page(tab);
		if (app.inside) arrange();
	}
	redraw();
}

static void loading_changed(WebKitWebView *view, GParamSpec *spec, Tab *tab)
{
	(void)spec;
	tab->loading = webkit_web_view_is_loading(view);
	redraw();
}

static void address_changed(WebKitWebView *view, GParamSpec *spec, Tab *tab)
{
	(void)spec;
	const char *address = webkit_web_view_get_uri(view);
	if (is_page(address)) set_text(&tab->address, address);
	redraw();
}

static void title_changed(WebKitWebView *view, GParamSpec *spec, Tab *tab)
{
	(void)spec;
	const char *title = webkit_web_view_get_title(view);
	g_autofree char *host = host_of(tab->address);
	set_text(&tab->title, title && *title ? title : host);
	note_page(tab);
	if (tab == tab_now()) gtk_window_set_title(GTK_WINDOW(app.window), tab->title);
	redraw();
}

static void icon_changed(WebKitWebView *view, GParamSpec *spec, Tab *tab)
{
	(void)spec;
	cairo_surface_t *icon = webkit_web_view_get_favicon(view);
	if (tab->icon) cairo_surface_destroy(tab->icon);
	tab->icon = icon ? cairo_surface_reference(icon) : NULL;
	redraw();
}

static void page_stopped(WebKitWebView *view, WebKitWebProcessTerminationReason reason, Tab *tab)
{
	(void)view;
	if (reason == WEBKIT_WEB_PROCESS_TERMINATED_BY_API) return;
	tab->kind = STOPPED;
	tab->loading = FALSE;
	arrange();
}

static void ask(const char *format, const char *who)
{
	g_autofree char *told = g_strdup_printf(format, *who ? who : "this page");
	show_card(NO_CARD);
	set_text(&app.ask, told);
}

/* What a page may not simply do; only the tab in front may ask at all. */
static gboolean wants(WebKitWebView *view, WebKitPermissionRequest *request, Tab *tab)
{
	(void)view;
	const char *words = NULL;
	if (WEBKIT_IS_POINTER_LOCK_PERMISSION_REQUEST(request)) {
		webkit_permission_request_allow(request);
		return TRUE;
	}
	if (WEBKIT_IS_USER_MEDIA_PERMISSION_REQUEST(request)) {
		WebKitUserMediaPermissionRequest *media = WEBKIT_USER_MEDIA_PERMISSION_REQUEST(request);
		gboolean sound = webkit_user_media_permission_is_for_audio_device(media);
		gboolean sight = webkit_user_media_permission_is_for_video_device(media);
		words = sound && sight ? "Let %s use the camera and microphone?" : sight ? "Let %s use the camera?" : "Let %s use the microphone?";
	} else if (WEBKIT_IS_GEOLOCATION_PERMISSION_REQUEST(request)) {
		words = "Let %s see where you are?";
	} else if (WEBKIT_IS_CLIPBOARD_PERMISSION_REQUEST(request)) {
		words = "Let %s read what you copied?";
	} else if (WEBKIT_IS_MEDIA_KEY_SYSTEM_PERMISSION_REQUEST(request)) {
		words = "Let %s play protected video?";
	}
	if (!words || tab != tab_now() || app.typing) {
		webkit_permission_request_deny(request);
		return TRUE;
	}
	g_autofree char *host = host_of(tab->address);
	ask(words, host);
	app.asks = g_object_ref(request);
	show_card(ASK_CARD);
	return TRUE;
}

/* A link for another app, such as a sign-in going back to it. */
static void hand_over(Tab *tab, const char *address, gboolean clicked)
{
	g_autofree char *scheme = g_uri_parse_scheme(address);
	g_autoptr(GAppInfo) helper = scheme ? g_app_info_get_default_for_uri_scheme(scheme) : NULL;
	if (tab != tab_now()) return;
	if (!helper || g_str_has_prefix(g_app_info_get_id(helper) ? g_app_info_get_id(helper) : "", "aeros-web")) {
		if (clicked) say("There is no app here for \"%s\" links", scheme ? scheme : "such");
		return;
	}
	ask("Open this link with %s?", g_app_info_get_name(helper));
	app.helper = g_object_ref(helper);
	app.helped = g_strdup(address);
	show_card(ASK_CARD);
}

/* The tab was opened for a file: it goes again, or back to the start. */
static gboolean only_a_file(gpointer data)
{
	Tab *tab = data;
	guint at;
	tab->later = 0;
	if (!g_ptr_array_find(app.tabs, tab, &at) || tab->opened) return G_SOURCE_REMOVE;
	if (app.tabs->len > 1) {
		remove_tab((int)at);
		return G_SOURCE_REMOVE;
	}
	tab->kind = START;
	tab->loading = FALSE;
	g_clear_pointer(&tab->title, g_free);
	g_clear_pointer(&tab->address, g_free);
	arrange();
	return G_SOURCE_REMOVE;
}

/* `address` without what only tells whose click it was; NULL when there is
 * nothing of that kind in it. */
static char *without_trackers(const char *address)
{
	static const char *const names[] = { "fbclid", "gclid", "dclid", "gbraid", "wbraid", "msclkid", "yclid", "twclid",
		"ttclid", "mc_eid", "igshid", "igsh", "_hsenc", "_hsmi", "mkt_tok", NULL };
	const char *query = address ? strchr(address, '?') : NULL, *end = query ? query + strcspn(query, "#") : NULL;
	if (!query || !is_web(address) || memchr(address, '#', (size_t)(query - address))) return NULL;
	GString *kept = g_string_new_len(address, query - address);
	gboolean cut = FALSE;
	char before = '?';
	for (const char *part = query + 1; part <= end;) {
		size_t length = strcspn(part, "&#");
		g_autofree char *name = g_strndup(part, strcspn(part, "=&#"));
		if (g_strv_contains(names, name)) cut = TRUE;
		else {
			g_string_append_c(kept, before);
			g_string_append_len(kept, part, (gssize)length);
			before = '&';
		}
		part += length + 1;
	}
	g_string_append(kept, end);
	return g_string_free(kept, !cut);
}

static gboolean decide(WebKitWebView *view, WebKitPolicyDecision *decision, WebKitPolicyDecisionType type, Tab *tab)
{
	(void)view;
	if (type == WEBKIT_POLICY_DECISION_TYPE_RESPONSE) {
		if (webkit_response_policy_decision_is_mime_type_supported(WEBKIT_RESPONSE_POLICY_DECISION(decision))) return FALSE;
		webkit_policy_decision_download(decision);
		if (!tab->opened && !tab->later) tab->later = g_idle_add(only_a_file, tab);
		return TRUE;
	}
	WebKitNavigationAction *action = webkit_navigation_policy_decision_get_navigation_action(WEBKIT_NAVIGATION_POLICY_DECISION(decision));
	const char *address = webkit_uri_request_get_uri(webkit_navigation_action_get_request(action));
	gboolean link = webkit_navigation_action_get_navigation_type(action) == WEBKIT_NAVIGATION_TYPE_LINK_CLICKED;
	gboolean aside = webkit_navigation_action_get_mouse_button(action) == 2
		|| (webkit_navigation_action_get_modifiers(action) & GDK_CONTROL_MASK);
	g_autofree char *clean = app.clean && link ? without_trackers(address) : NULL;
	if (link && aside && is_web(address)) {
		new_tab(clean ? clean : address, tab->secret, FALSE);
		webkit_policy_decision_ignore(decision);
		return TRUE;
	}
	g_autofree char *scheme = g_uri_parse_scheme(address);
	static const char *const inside[] = { "http", "https", "about", "data", "blob", "file", "javascript", "webkit", "webkit-pdfjs-viewer", NULL };
	if (scheme && !g_strv_contains(inside, scheme)) {
		webkit_policy_decision_ignore(decision);
		hand_over(tab, address, webkit_navigation_action_is_user_gesture(action));
		return TRUE;
	}
	if (clean && type == WEBKIT_POLICY_DECISION_TYPE_NAVIGATION_ACTION) {
		webkit_policy_decision_ignore(decision);
		webkit_web_view_load_uri(view, clean);
		return TRUE;
	}
	if (app.inside && type == WEBKIT_POLICY_DECISION_TYPE_NAVIGATION_ACTION) {
		static const WebKitAutoplayPolicy plays[] = { WEBKIT_AUTOPLAY_ALLOW, WEBKIT_AUTOPLAY_ALLOW_WITHOUT_SOUND, WEBKIT_AUTOPLAY_DENY };
		g_autoptr(WebKitWebsitePolicies) policies = webkit_website_policies_new_with_policies("autoplay", plays[app.autoplay], NULL);
		webkit_policy_decision_use_with_policies(decision, policies);
		return TRUE;
	}
	return FALSE;
}

static void hovers(WebKitWebView *view, WebKitHitTestResult *over, guint modifiers, Tab *tab)
{
	(void)view; (void)modifiers; (void)tab;
	const char *link = webkit_hit_test_result_context_is_link(over) ? webkit_hit_test_result_get_link_uri(over) : NULL;
	gtk_label_set_text(GTK_LABEL(app.hint), link ? link : "");
	gtk_widget_set_visible(app.hint, link && !app.inside);
	if (app.inside) tell_soon();
}

static gboolean context_menu(WebKitWebView *view, WebKitContextMenu *menu, GdkEvent *event, WebKitHitTestResult *over, Tab *tab)
{
	(void)view; (void)event; (void)over; (void)tab;
	static const struct { WebKitContextMenuAction action; const char *label; } names[] = {
		{ WEBKIT_CONTEXT_MENU_ACTION_OPEN_LINK_IN_NEW_WINDOW, "Open link in a new tab" },
		{ WEBKIT_CONTEXT_MENU_ACTION_OPEN_IMAGE_IN_NEW_WINDOW, "Open picture in a new tab" },
		{ WEBKIT_CONTEXT_MENU_ACTION_OPEN_FRAME_IN_NEW_WINDOW, "Open frame in a new tab" },
		{ WEBKIT_CONTEXT_MENU_ACTION_OPEN_VIDEO_IN_NEW_WINDOW, "Open video in a new tab" } };
	for (guint i = 0; i < webkit_context_menu_get_n_items(menu); i++) {
		WebKitContextMenuItem *item = webkit_context_menu_get_item_at_position(menu, i);
		for (guint n = 0; n < G_N_ELEMENTS(names); n++) {
			if (webkit_context_menu_item_get_stock_action(item) != names[n].action) continue;
			webkit_context_menu_remove(menu, item);
			webkit_context_menu_insert(menu, webkit_context_menu_item_new_from_stock_action_with_label(names[n].action, names[n].label), (int)i);
			break;
		}
	}
	return FALSE;
}

static gboolean page_pressed(GtkWidget *view, GdkEventButton *event, Tab *tab)
{
	(void)tab;
	if (app.shows != NO_CARD && app.shows != FIND_CARD && app.shows != ASK_CARD) show_card(NO_CARD);
	if (app.typing) stop_typing();
	if (event->button == 8) webkit_web_view_go_back(WEBKIT_WEB_VIEW(view));
	if (event->button == 9) webkit_web_view_go_forward(WEBKIT_WEB_VIEW(view));
	return event->button == 8 || event->button == 9;
}

static gboolean page_whole(WebKitWebView *view, Tab *tab)
{
	(void)view;
	app.whole = tab == tab_now();
	show_card(NO_CARD);
	return FALSE;
}

static gboolean page_unwhole(WebKitWebView *view, Tab *tab)
{
	(void)view; (void)tab;
	app.whole = FALSE;
	arrange();
	return FALSE;
}

static void found_text(WebKitFindController *finder, guint count, gpointer unused)
{
	(void)finder; (void)unused;
	app.matches = (int)MIN(count, 9999);
	redraw();
}

static void found_nothing(WebKitFindController *finder, gpointer unused) { found_text(finder, 0, unused); }

static GtkWidget *page_opens(WebKitWebView *view, WebKitNavigationAction *action, Tab *tab);
static void page_closes(WebKitWebView *view, Tab *tab);

static WebKitWebContext *private_context(void)
{
	if (app.closed) return app.closed;
	app.closed = webkit_web_context_new_ephemeral();
	webkit_web_context_set_sandbox_enabled(app.closed, app.sandbox);
	g_signal_connect(app.closed, "download-started", G_CALLBACK(download_started), NULL);
	return app.closed;
}

static void make_view(Tab *tab, WebKitWebView *related)
{
	static WebKitUserScript *always;
	if (!always) always = page_script(NO_TRANSITIONS, NULL);
	g_autoptr(WebKitUserContentManager) manager = webkit_user_content_manager_new();
	webkit_user_content_manager_add_script(manager, always);
	tab->view = related
		? g_object_new(WEBKIT_TYPE_WEB_VIEW, "related-view", related, "user-content-manager", manager, "settings", app.settings, NULL)
		: g_object_new(WEBKIT_TYPE_WEB_VIEW, "web-context", tab->secret ? private_context() : app.open,
			"user-content-manager", manager, "settings", app.settings, NULL);
	webkit_web_view_set_zoom_level(tab->view, K * app.zoom);
	g_signal_connect(tab->view, "load-changed", G_CALLBACK(load_changed), tab);
	g_signal_connect(tab->view, "load-failed", G_CALLBACK(load_failed), tab);
	g_signal_connect(tab->view, "load-failed-with-tls-errors", G_CALLBACK(load_unsafe), tab);
	g_signal_connect(tab->view, "notify::is-loading", G_CALLBACK(loading_changed), tab);
	g_signal_connect(tab->view, "notify::estimated-load-progress", G_CALLBACK(loading_changed), tab);
	g_signal_connect(tab->view, "notify::uri", G_CALLBACK(address_changed), tab);
	g_signal_connect(tab->view, "notify::title", G_CALLBACK(title_changed), tab);
	g_signal_connect(tab->view, "notify::favicon", G_CALLBACK(icon_changed), tab);
	g_signal_connect(tab->view, "web-process-terminated", G_CALLBACK(page_stopped), tab);
	g_signal_connect(tab->view, "permission-request", G_CALLBACK(wants), tab);
	g_signal_connect(tab->view, "decide-policy", G_CALLBACK(decide), tab);
	g_signal_connect(tab->view, "mouse-target-changed", G_CALLBACK(hovers), tab);
	g_signal_connect(tab->view, "context-menu", G_CALLBACK(context_menu), tab);
	g_signal_connect(tab->view, "button-press-event", G_CALLBACK(page_pressed), tab);
	g_signal_connect(tab->view, "enter-fullscreen", G_CALLBACK(page_whole), tab);
	g_signal_connect(tab->view, "leave-fullscreen", G_CALLBACK(page_unwhole), tab);
	g_signal_connect(tab->view, "create", G_CALLBACK(page_opens), tab);
	g_signal_connect(tab->view, "close", G_CALLBACK(page_closes), tab);
	WebKitFindController *finder = webkit_web_view_get_find_controller(tab->view);
	g_signal_connect(finder, "found-text", G_CALLBACK(found_text), NULL);
	g_signal_connect(finder, "failed-to-find-text", G_CALLBACK(found_nothing), NULL);
	gtk_widget_show(GTK_WIDGET(tab->view));
	gtk_container_add(GTK_CONTAINER(app.pages), GTK_WIDGET(tab->view));
	use_filter(tab, NULL);
}

static void open_address(Tab *tab, const char *address)
{
	if (!is_page(address)) return;
	if (!tab->view) make_view(tab, NULL);
	tab->kind = WEB;
	set_text(&tab->address, address);
	if (!tab->title || !*tab->title) tab->title = host_of(address);
	use_filter(tab, address);
	webkit_web_view_load_uri(tab->view, address);
	arrange();
	gtk_widget_grab_focus(GTK_WIDGET(tab->view));
	save_soon();
}

static Tab *add_tab(gboolean secret, int at)
{
	Tab *tab = g_new0(Tab, 1);
	tab->id = ++app.ids;
	tab->secret = secret;
	g_ptr_array_insert(app.tabs, at, tab);
	return tab;
}

static void show_tab(int index)
{
	if (index < 0 || index >= (int)app.tabs->len) return;
	if (app.shows != NO_CARD) show_card(NO_CARD);
	app.typing = FALSE;
	app.now = index;
	gtk_widget_hide(app.hint);
	Tab *tab = tab_now();
	tab->looked = ++app.looks;
	if (tab->kind == WEB && !tab->view) open_address(tab, tab->address); /* from last time */
	else arrange();
	if (tab->kind == START && !app.inside) start_typing();
	else gtk_widget_grab_focus(tab->kind == WEB && tab->view ? GTK_WIDGET(tab->view) : app.board);
}

/* NULL opens the start page. */
static Tab *new_tab(const char *address, gboolean secret, gboolean show)
{
	if (app.tabs->len >= MOST_TABS) {
		say("That is enough tabs: close one first");
		return NULL;
	}
	int at = app.place == 1 ? 0 : address && app.place == 0 && app.tabs->len ? app.now + 1 : (int)app.tabs->len;
	if (at <= app.now && app.tabs->len) app.now++;
	Tab *tab = add_tab(secret, at);
	if (address && show) {
		show_tab(at);
		open_address(tab, address);
	} else if (address) {
		make_view(tab, NULL);
		tab->kind = WEB;
		set_text(&tab->address, address);
		tab->title = host_of(address);
		webkit_web_view_load_uri(tab->view, address);
		arrange();
	} else {
		show_tab(at);
	}
	return tab;
}

static void show_list(Kind kind)
{
	for (guint i = 0; i < app.tabs->len; i++)
		if (((Tab *)g_ptr_array_index(app.tabs, i))->kind == kind) {
			show_tab((int)i);
			return;
		}
	Tab *tab = tab_now();
	if (tab->kind != START || tab->secret) tab = add_tab(FALSE, app.now + 1);
	tab->kind = kind;
	set_text(&tab->title, kind == HISTORY ? "History" : kind == MARKS ? "Bookmarks" : "Downloads");
	guint at = 0;
	g_ptr_array_find(app.tabs, tab, &at);
	show_tab((int)at);
}

static GtkWidget *page_opens(WebKitWebView *view, WebKitNavigationAction *action, Tab *tab)
{
	if (!webkit_navigation_action_is_user_gesture(action) || app.tabs->len >= MOST_TABS) {
		say("A pop-up was stopped");
		return NULL;
	}
	Tab *made = add_tab(tab->secret, app.now + 1);
	made->kind = WEB;
	make_view(made, view);
	set_text(&made->address, webkit_uri_request_get_uri(webkit_navigation_action_get_request(action)));
	made->title = host_of(made->address);
	show_tab(app.now + 1);
	return GTK_WIDGET(made->view);
}

static void remove_tab(int index)
{
	Tab *tab = g_ptr_array_steal_index(app.tabs, (guint)index);
	if (!tab->secret && tab->opened && tab->kind == WEB && is_web(tab->address)) {
		g_ptr_array_add(app.shut, g_strdup(tab->address));
		if (app.shut->len > 50) g_ptr_array_remove_index(app.shut, 0);
	}
	gboolean was_start = tab->kind == START, front = index == app.now, secret = tab->secret;
	if (index < app.now || app.now >= (int)app.tabs->len) app.now = MAX(0, app.now - 1);
	if (!app.tabs->len) {
		add_tab(FALSE, 0);
		if (was_start && !app.inside) {
			gtk_widget_destroy(app.window);
			return;
		}
	}
	if (front) {
		if (app.goes_back)
			for (guint i = 0; i < app.tabs->len; i++)
				if (((Tab *)g_ptr_array_index(app.tabs, i))->looked > tab_now()->looked) app.now = (int)i;
		app.shows = NO_CARD;
		answer(FALSE);
		app.whole = FALSE;
		show_tab(app.now);
	}
	if (tab->view) {
		g_signal_handlers_disconnect_by_data(tab->view, tab);
		gtk_widget_destroy(GTK_WIDGET(tab->view));
	}
	if (tab->later) g_source_remove(tab->later);
	if (tab->icon) cairo_surface_destroy(tab->icon);
	g_free(tab->title);
	g_free(tab->address);
	g_free(tab->noted);
	g_free(tab);
	gboolean others = FALSE;
	for (guint i = 0; i < app.tabs->len; i++) others |= ((Tab *)g_ptr_array_index(app.tabs, i))->secret;
	/* Its cookies go with the last private tab. */
	if (secret && !others) g_clear_object(&app.closed);
	arrange();
	save_soon();
}

/* The page may ask first (something typed there); a second press, or a
 * page that hangs, closes at once. */
static void close_tab(int index)
{
	Tab *tab = g_ptr_array_index(app.tabs, index);
	if (tab->kind == WEB && tab->view && !tab->closing && webkit_web_view_get_is_web_process_responsive(tab->view)) {
		tab->closing = TRUE;
		webkit_web_view_try_close(tab->view);
		return;
	}
	remove_tab(index);
}

static void page_closes(WebKitWebView *view, Tab *tab)
{
	(void)view;
	guint at;
	if (g_ptr_array_find(app.tabs, tab, &at)) remove_tab((int)at);
}

/* --------------------------------------------------------------- actions */

static void set_zoom(double zoom)
{
	Tab *tab = tab_now();
	if (tab->kind == WEB && tab->view) webkit_web_view_set_zoom_level(tab->view, CLAMP(zoom, 0.3, 4) * K);
	redraw();
}

static void step_zoom(int way)
{
	static const double steps[] = { 0.3, 0.5, 0.67, 0.8, 0.9, 1, 1.1, 1.25, 1.5, 1.75, 2, 2.5, 3, 4 };
	Tab *tab = tab_now();
	if (tab->kind != WEB || !tab->view) return;
	double zoom = webkit_web_view_get_zoom_level(tab->view) / K, next = zoom;
	for (guint i = 0; i < G_N_ELEMENTS(steps); i++) {
		if (way < 0 && steps[i] < zoom - 0.01) next = steps[i];
		if (way > 0 && steps[i] > zoom + 0.01) { next = steps[i]; break; }
	}
	set_zoom(next);
}

static void toggle_mark(void)
{
	Tab *tab = tab_now();
	if (tab->kind != WEB || !is_web(tab->address)) return;
	int at = find_visit(app.marks, tab->address);
	if (at >= 0) g_ptr_array_remove_index(app.marks, (guint)at);
	else if (app.marks->len >= MOST_MARKS) say("The bookmarks are full");
	else add_visit(app.marks, MOST_MARKS, tab->address, tab->title);
	say(at >= 0 ? "Bookmark removed" : "Bookmarked");
	save_soon();
}

static void cleared(GObject *manager, GAsyncResult *result, gpointer unused)
{
	(void)unused;
	gboolean done = webkit_website_data_manager_clear_finish(WEBKIT_WEBSITE_DATA_MANAGER(manager), result, NULL);
	say(done ? "History and cookies are cleared" : "Some of it could not be cleared");
}

static void clear_all(void)
{
	g_ptr_array_set_size(app.visits, 0);
	g_ptr_array_set_size(app.shut, 0);
	g_ptr_array_set_size(app.last, 0);
	webkit_favicon_database_clear(webkit_web_context_get_favicon_database(app.open));
	for (guint i = 0; i < app.tabs->len; i++) g_clear_pointer(&((Tab *)g_ptr_array_index(app.tabs, i))->noted, g_free);
	webkit_website_data_manager_clear(webkit_web_context_get_website_data_manager(app.open), WEBKIT_WEBSITE_DATA_ALL, 0, NULL, cleared, NULL);
	g_autofree char *open = file_of("open");
	g_unlink(open);
	save_now(NULL);
}

static void forgotten(GObject *manager, GAsyncResult *result, gpointer words)
{
	gboolean done = webkit_website_data_manager_clear_finish(WEBKIT_WEBSITE_DATA_MANAGER(manager), result, NULL);
	say(done ? words : "Some of it could not be cleared");
}

static void clear_some(const char *what)
{
	WebKitWebsiteDataManager *manager = webkit_web_context_get_website_data_manager(app.open);
	const WebKitWebsiteDataTypes copies = WEBKIT_WEBSITE_DATA_MEMORY_CACHE | WEBKIT_WEBSITE_DATA_DISK_CACHE;
	if (g_str_equal(what, "cache")) {
		webkit_website_data_manager_clear(manager, copies, 0, NULL, forgotten, "The cache is cleared");
	} else if (g_str_equal(what, "cookies")) {
		webkit_website_data_manager_clear(manager, WEBKIT_WEBSITE_DATA_ALL & ~copies, 0, NULL, forgotten, "You are signed out everywhere");
	} else if (g_str_equal(what, "history")) {
		g_ptr_array_set_size(app.visits, 0);
		g_ptr_array_set_size(app.shut, 0);
		webkit_favicon_database_clear(webkit_web_context_get_favicon_database(app.open));
		for (guint i = 0; i < app.tabs->len; i++) g_clear_pointer(&((Tab *)g_ptr_array_index(app.tabs, i))->noted, g_free);
		save_now(NULL);
		say("History is cleared");
	}
}

/* One of AerOS's settings: "<name> <number>". */
static void set_choice(const char *rest)
{
	g_auto(GStrv) words = g_strsplit(rest, " ", 2);
	if (!words[0] || !words[1]) return;
	int to = atoi(words[1]);
	if (g_str_equal(words[0], "ads")) {
		if (app.ads_off == !to) return;
		app.ads_off = !to;
		save_choices();
		filter_everywhere();
	} else if (g_str_equal(words[0], "itp")) {
		webkit_website_data_manager_set_itp_enabled(webkit_web_context_get_website_data_manager(app.open), to != 0);
	} else if (g_str_equal(words[0], "clean")) app.clean = to != 0;
	else if (g_str_equal(words[0], "play")) app.autoplay = CLAMP(to, 0, 2);
	else if (g_str_equal(words[0], "place")) app.place = CLAMP(to, 0, 2);
	else if (g_str_equal(words[0], "before")) app.goes_back = to != 0;
	else if (g_str_equal(words[0], "zoom")) {
		double zoom = CLAMP(to, 20, 400) / 100.0;
		if (zoom == app.zoom) return;
		app.zoom = zoom;
		for (guint i = 0; i < app.tabs->len; i++) {
			Tab *tab = g_ptr_array_index(app.tabs, i);
			if (tab->view) webkit_web_view_set_zoom_level(tab->view, K * zoom);
		}
	}
}

/* The tabs from last time; each but the one in front loads when it is shown. */
static void open_last(void)
{
	if (app.tabs->len != 1 || tab_now()->kind != START || !app.last->len) return;
	g_autoptr(GPtrArray) pages = app.last;
	app.last = g_ptr_array_new_with_free_func(g_free);
	for (guint i = 0; i < pages->len; i++) {
		Tab *tab = i ? add_tab(FALSE, (int)i) : tab_now();
		tab->kind = WEB;
		set_text(&tab->address, g_ptr_array_index(pages, i));
		tab->title = host_of(tab->address);
	}
	app.typing = FALSE;
	show_tab(CLAMP(app.last_front, 0, (int)app.tabs->len - 1));
}

static void print_page(void)
{
	Tab *tab = tab_now();
	if (tab->kind != WEB || !tab->view) return;
	g_autoptr(WebKitPrintOperation) print = webkit_print_operation_new(tab->view);
	webkit_print_operation_run_dialog(print, GTK_WINDOW(app.window));
}

static void reload_page(gboolean all)
{
	Tab *tab = tab_now();
	if (tab->kind == STOPPED || (tab->kind == WEB && tab->failed)) {
		g_autofree char *address = g_strdup(tab->address);
		open_address(tab, address);
	} else if (tab->kind == WEB && tab->loading) {
		webkit_web_view_stop_loading(tab->view);
	} else if (tab->kind == WEB) {
		if (all) webkit_web_view_reload_bypass_cache(tab->view); else webkit_web_view_reload(tab->view);
	}
}

static void menu_row(int row)
{
	if (row == M_CLEAR && !app.sure) {
		app.sure = TRUE;
		redraw();
		return;
	}
	show_card(NO_CARD);
	switch (row) {
	case M_FIND: show_card(FIND_CARD); break;
	case M_MARK: toggle_mark(); break;
	case M_SECRET: new_tab(NULL, TRUE, TRUE); break;
	case M_MARKS: show_list(MARKS); break;
	case M_HISTORY: show_list(HISTORY); break;
	case M_LOADS: show_list(LOADS); break;
	case M_PRINT: print_page(); break;
	case M_CLEAR: clear_all(); break;
	}
}

static void open_row(int index)
{
	Tab *tab = tab_now();
	if (tab->kind == LOADS) {
		int at = (int)app.loads->len - 1 - index;
		if (at < 0) return;
		Load *load = g_ptr_array_index(app.loads, at);
		if (load->state == DONE && load->path) {
			g_autofree char *uri = g_filename_to_uri(load->path, NULL, NULL);
			if (!uri || !g_app_info_launch_default_for_uri(uri, NULL, NULL)) say("It is in Downloads: open it from Files");
		} else if (load->state == FAILED && load->address) {
			g_autofree char *address = g_strdup(load->address);
			g_ptr_array_remove_index(app.loads, (guint)at);
			g_object_unref(webkit_web_context_download_uri(app.open, address));
		}
		return;
	}
	GPtrArray *list = tab->kind == MARKS ? app.marks : app.visits;
	if (index >= (int)list->len) return;
	g_autofree char *address = g_strdup(((Visit *)g_ptr_array_index(list, index))->address);
	new_tab(address, FALSE, TRUE);
}

static void forget_row(int index)
{
	Tab *tab = tab_now();
	if (tab->kind == LOADS) {
		int at = (int)app.loads->len - 1 - index;
		if (at < 0) return;
		Load *load = g_ptr_array_index(app.loads, at);
		if (load->state == RUNS && load->load) webkit_download_cancel(load->load);
		else g_ptr_array_remove_index(app.loads, (guint)at);
	} else {
		GPtrArray *list = tab->kind == MARKS ? app.marks : app.visits;
		if (index < (int)list->len) g_ptr_array_remove_index(list, (guint)index);
		save_soon();
	}
	redraw();
}

static void act(int part, Target target, guint button)
{
	Tab *tab = tab_now();
	switch (target.what) {
	case BACKWARD: webkit_web_view_go_back(tab->view); break;
	case FORWARD: webkit_web_view_go_forward(tab->view); break;
	case ADDRESS: start_typing(); break;
	case SLIDERS: show_card(app.shows == MENU_CARD ? NO_CARD : MENU_CARD); break;
	case RELOAD: reload_page(FALSE); break;
	case SHIELD: show_card(app.shows == SHIELD_CARD ? NO_CARD : SHIELD_CARD); break;
	case LOADING: show_list(LOADS); break;
	case TAB: if (button == 2) close_tab(target.index); else if (target.index != app.now) show_tab(target.index); break;
	case TAB_CLOSE: close_tab(target.index); break;
	case NEW_TAB: new_tab(NULL, FALSE, TRUE); break;
	case GO:
		if (part == 2) {
			go_to(target.index);
		} else {
			g_autoptr(GPtrArray) list = favourites();
			if (target.index >= (int)list->len) break;
			g_autofree char *address = g_strdup(((Visit *)g_ptr_array_index(list, target.index))->address);
			if (button == 2) new_tab(address, tab->secret, FALSE);
			else { app.typing = FALSE; open_address(tab, address); }
		}
		break;
	case REOPEN: {
		g_autoptr(GPtrArray) pages = app.last;
		app.last = g_ptr_array_new_with_free_func(g_free);
		app.typing = FALSE;
		open_address(tab, g_ptr_array_index(pages, 0));
		for (guint i = pages->len - 1; i > 0; i--) new_tab(g_ptr_array_index(pages, i), FALSE, FALSE);
		break;
	}
	case POWER:
		app.ads_off = !app.ads_off;
		save_choices();
		filter_everywhere();
		if (tab->kind == WEB) webkit_web_view_reload(tab->view);
		break;
	case PAUSE: {
		char *host = host_of(tab->address);
		if (!g_hash_table_remove(app.allowed, host)) g_hash_table_add(app.allowed, g_steal_pointer(&host));
		g_free(host);
		save_choices();
		filter_everywhere();
		webkit_web_view_reload(tab->view);
		break;
	}
	case ROW: if (part == 2) menu_row(target.index); else open_row(target.index); break;
	case FORGET: forget_row(target.index); break;
	case ANSWER: answer(target.index == 1); show_card(NO_CARD); break;
	case SMALLER: step_zoom(-1); break;
	case LARGER: step_zoom(1); break;
	case AGAIN: reload_page(FALSE); break;
	default: break;
	}
}

/* ----------------------------------------------------- mouse and keyboard */

static Target target_at(int part, double x, double y)
{
	GArray *list = app.targets[part];
	for (guint i = list->len; i-- > 0;) {
		Target one = g_array_index(list, Target, i);
		if (x >= one.box.x && x < one.box.x + one.box.w && y >= one.box.y && y < one.box.y + one.box.h) return one;
	}
	return (Target){ NOTHING, 0, { 0, 0, 0, 0 } };
}

static gboolean pressed(GtkWidget *area, GdkEventButton *event, gpointer data)
{
	int part = GPOINTER_TO_INT(data);
	if (event->type != GDK_BUTTON_PRESS || (event->button != 1 && event->button != 2)) return TRUE;
	Target target = target_at(part, event->x / K, event->y / K);
	gboolean own = part == 2 || (part == 0 && (target.what == SLIDERS || target.what == SHIELD));
	if (!own && app.shows != NO_CARD && app.shows != FIND_CARD) show_card(NO_CARD);
	if (part != 2 && target.what != ADDRESS && app.typing && tab_now()->kind != START) stop_typing();
	if (part == 1 && !app.typing) gtk_widget_grab_focus(area);
	if (part == 0 && target.what == TAB && event->button == 1) {
		app.dragged = target.index;
		app.down_x = event->x / K;
		app.drag_from = app.down_x - ((Tab *)g_ptr_array_index(app.tabs, target.index))->x;
	}
	if (event->button == 1 || target.what == TAB || target.what == GO) act(part, target, event->button);
	return TRUE;
}

static gboolean released(GtkWidget *area, GdkEventButton *event, gpointer data)
{
	(void)area; (void)event; (void)data;
	app.dragged = -1;
	return TRUE;
}

static void drag_tab(double x)
{
	double wide = gtk_widget_get_allocated_width(app.bar) / K;
	double each = CLAMP((wide - 72) / app.tabs->len, TAB_LEAST, TAB_MOST);
	if (app.dragged >= (int)app.tabs->len || fabs(x - app.down_x) < 6) return;
	Tab *tab = g_ptr_array_index(app.tabs, app.dragged);
	double middle = x - app.drag_from + each / 2, first = ((Tab *)g_ptr_array_index(app.tabs, 0))->x;
	int to = CLAMP((int)floor((middle - first) / each), 0, (int)app.tabs->len - 1);
	if (to == app.dragged) return;
	g_ptr_array_steal_index(app.tabs, (guint)app.dragged);
	g_ptr_array_insert(app.tabs, to, tab);
	app.dragged = app.now = to;
	app.down_x = x;
	save_soon();
	redraw();
}

static gboolean moved(GtkWidget *area, GdkEventMotion *event, gpointer data)
{
	int part = GPOINTER_TO_INT(data);
	if (part == 0 && app.dragged >= 0 && (event->state & GDK_BUTTON1_MASK)) {
		drag_tab(event->x / K);
		return TRUE;
	}
	Target over = target_at(part, event->x / K, event->y / K);
	if (over.what == app.over.what && over.index == app.over.index && part == app.over_part) return TRUE;
	app.over = over;
	app.over_part = part;
	GdkCursor *cursor = gdk_cursor_new_from_name(gtk_widget_get_display(area), over.what == ADDRESS ? "text" : over.what == NOTHING || over.what == TAB ? "default" : "pointer");
	gdk_window_set_cursor(gtk_widget_get_window(area), cursor);
	if (cursor) g_object_unref(cursor);
	redraw();
	return TRUE;
}

static gboolean pointer_left(GtkWidget *area, GdkEventCrossing *event, gpointer data)
{
	(void)area; (void)event;
	if (app.over_part == GPOINTER_TO_INT(data)) app.over.what = NOTHING;
	redraw();
	return TRUE;
}

static gboolean wheeled(GtkWidget *area, GdkEventScroll *event, gpointer unused)
{
	(void)area; (void)unused;
	double dx = 0, dy = event->direction == GDK_SCROLL_UP ? -1 : event->direction == GDK_SCROLL_DOWN ? 1 : 0;
	if (event->direction == GDK_SCROLL_SMOOTH) gdk_event_get_scroll_deltas((GdkEvent *)event, &dx, &dy);
	tab_now()->scroll += dy * 90;
	redraw();
	return TRUE;
}

static void look_for(GtkEntry *entry, int way)
{
	Tab *tab = tab_now();
	const char *text = gtk_entry_get_text(entry);
	if (!tab->view) return;
	WebKitFindController *finder = webkit_web_view_get_find_controller(tab->view);
	if (!*text) {
		webkit_find_controller_search_finish(finder);
		app.matches = 0;
	} else if (way > 0) {
		webkit_find_controller_search_next(finder);
	} else if (way < 0) {
		webkit_find_controller_search_previous(finder);
	} else {
		webkit_find_controller_search(finder, text, WEBKIT_FIND_OPTIONS_CASE_INSENSITIVE | WEBKIT_FIND_OPTIONS_WRAP_AROUND, 9999);
	}
	redraw();
}

static void find_typed(GtkEditable *entry, gpointer unused) { (void)unused; look_for(GTK_ENTRY(entry), 0); }

static gboolean find_key(GtkWidget *entry, GdkEventKey *event, gpointer unused)
{
	(void)unused;
	if (event->keyval == GDK_KEY_Escape) show_card(NO_CARD);
	else if (event->keyval == GDK_KEY_Return || event->keyval == GDK_KEY_KP_Enter) look_for(GTK_ENTRY(entry), event->state & GDK_SHIFT_MASK ? -1 : 1);
	else return FALSE;
	return TRUE;
}

/* The letter on the key as a Latin keyboard has it, whatever the layout. */
static guint latin(GdkEventKey *event)
{
	guint key = gdk_keyval_to_lower(event->keyval);
	if (key < 0x80 || key >= 0xfe00) return key;
	guint other = 0;
	GdkKeymap *map = gdk_keymap_get_for_display(gtk_widget_get_display(app.window));
	if (gdk_keymap_translate_keyboard_state(map, event->hardware_keycode, 0, 0, &other, NULL, NULL, NULL)) return other;
	return key;
}

static gboolean key(GtkWidget *window, GdkEventKey *event, gpointer unused)
{
	(void)window; (void)unused;
	guint held = event->state & (GDK_CONTROL_MASK | GDK_SHIFT_MASK | GDK_MOD1_MASK), letter = latin(event);
	gboolean shift = held & GDK_SHIFT_MASK;
	Tab *tab = tab_now();
	if (held == GDK_MOD1_MASK && (letter == GDK_KEY_Left || letter == GDK_KEY_Right) && tab->view) {
		if (letter == GDK_KEY_Left) webkit_web_view_go_back(tab->view); else webkit_web_view_go_forward(tab->view);
		return TRUE;
	}
	if (letter == GDK_KEY_F5) { reload_page(held & GDK_CONTROL_MASK); return TRUE; }
	if (letter == GDK_KEY_F6) { start_typing(); return TRUE; }
	if (letter == GDK_KEY_F3 && app.shows == FIND_CARD) { look_for(GTK_ENTRY(app.finder), shift ? -1 : 1); return TRUE; }
	if (letter == GDK_KEY_Escape && app.shows != NO_CARD) {
		show_card(NO_CARD);
		return TRUE;
	}
	if (!(held & GDK_CONTROL_MASK) || (held & GDK_MOD1_MASK)) return FALSE;
	int count = (int)app.tabs->len;
	const char *aeros = letter == 't' && !shift ? "newtab" : letter == 'n' ? (shift ? "private" : "newtab") : letter == 'f' ? "find"
		: letter == 'h' ? "history" : letter == 'b' ? "bookmarks" : letter == 'j' ? "downloads" : letter == ',' ? "settings" : NULL;
	if (app.inside && aeros) {
		call_aeros(aeros);
		return TRUE;
	}
	switch (letter) {
	case 't':
		if (!shift) new_tab(NULL, FALSE, TRUE);
		else if (app.shut->len) {
			g_autofree char *address = g_ptr_array_steal_index(app.shut, app.shut->len - 1);
			new_tab(address, FALSE, TRUE);
		}
		return TRUE;
	case 'n': new_tab(NULL, shift, TRUE); return TRUE;
	case 'w': close_tab(app.now); return TRUE;
	case 'l': case 'k': start_typing(); return TRUE;
	case 'r': reload_page(shift); return TRUE;
	case 'f': if (tab->kind == WEB) { show_card(FIND_CARD); find_typed(GTK_EDITABLE(app.finder), NULL); } return TRUE;
	case 'd': toggle_mark(); return TRUE;
	case 'h': show_list(HISTORY); return TRUE;
	case 'b': show_list(MARKS); return TRUE;
	case 'j': show_list(LOADS); return TRUE;
	case 'p': print_page(); return TRUE;
	case GDK_KEY_plus: case GDK_KEY_equal: case GDK_KEY_KP_Add: step_zoom(1); return TRUE;
	case GDK_KEY_minus: case GDK_KEY_KP_Subtract: step_zoom(-1); return TRUE;
	case GDK_KEY_0: case GDK_KEY_KP_0: set_zoom(1); return TRUE;
	case GDK_KEY_Tab: case GDK_KEY_ISO_Left_Tab: show_tab((app.now + (shift ? count - 1 : 1)) % count); return TRUE;
	case GDK_KEY_Page_Up: show_tab((app.now + count - 1) % count); return TRUE;
	case GDK_KEY_Page_Down: show_tab((app.now + 1) % count); return TRUE;
	}
	if (letter >= '1' && letter <= '9' && !shift) {
		show_tab(letter == '9' ? count - 1 : MIN((int)(letter - '1'), count - 1));
		return TRUE;
	}
	return FALSE;
}

static gboolean place(GtkOverlay *overlay, GtkWidget *child, GdkRectangle *at, gpointer unused)
{
	(void)overlay; (void)unused;
	Box box = card_box();
	if (child == app.entry) {
		Box pill = pill_box(gtk_widget_get_allocated_width(app.layers) / K);
		box = (Box){ pill.x + 40, pill.y + 3, pill.w - 80, pill.h - 6 };
	} else if (child == app.finder) {
		box = (Box){ box.x + 14, box.y + 6, box.w - 104, box.h - 12 };
	} else if (child != app.card) {
		return FALSE;
	}
	*at = (GdkRectangle){ (int)(box.x * K), (int)(box.y * K), (int)ceil(box.w * K), (int)ceil(box.h * K) };
	return TRUE;
}

/* ------------------------------------------------------------- beginning */

/* One browser: a second start hands its address to the first and ends. */
static struct sockaddr_un meeting(void)
{
	struct sockaddr_un at = { .sun_family = AF_UNIX };
	g_snprintf(at.sun_path, sizeof at.sun_path, "%s/aeros-web", g_get_user_runtime_dir());
	return at;
}

static gboolean handed_over(const char *address)
{
	struct sockaddr_un at = meeting();
	int line = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
	gboolean met = line >= 0 && connect(line, (struct sockaddr *)&at, sizeof at) == 0;
	if (met) {
		g_autofree char *words = g_strconcat(address ? address : "", "\n", NULL);
		met = send(line, words, strlen(words), MSG_NOSIGNAL) == (ssize_t)strlen(words);
	}
	if (line >= 0) close(line);
	return met;
}

static gboolean visitor(gint listener, GIOCondition condition, gpointer unused)
{
	(void)condition; (void)unused;
	int line = accept4(listener, NULL, NULL, SOCK_CLOEXEC);
	if (line < 0) return G_SOURCE_CONTINUE;
	struct ucred who = { 0 };
	socklen_t size = sizeof who;
	struct timeval wait = { .tv_usec = 300000 };
	char words[MOST_ADDRESS + 2];
	gsize got = 0;
	setsockopt(line, SOL_SOCKET, SO_RCVTIMEO, &wait, sizeof wait);
	if (getsockopt(line, SOL_SOCKET, SO_PEERCRED, &who, &size) == 0 && who.uid == getuid()) {
		ssize_t more;
		while (got < sizeof words - 1 && !memchr(words, '\n', got) && (more = recv(line, words + got, sizeof words - 1 - got, 0)) > 0) got += (gsize)more;
		words[got] = 0;
		char *end = strchr(words, '\n');
		if (end) {
			*end = 0;
			Tab *tab = tab_now();
			if (g_str_equal(words, "aeros:inside")) {
				close(line);
				if (!app.inside) gtk_widget_destroy(app.window);
				return !app.inside ? G_SOURCE_REMOVE : G_SOURCE_CONTINUE;
			}
			if (is_page(words) && tab->kind == START && !tab->secret) { app.typing = FALSE; open_address(tab, words); }
			else if (is_page(words)) new_tab(words, FALSE, TRUE);
			else if (tab->kind != START && !app.inside) new_tab(NULL, FALSE, TRUE);
			if (app.inside) call_aeros("front"); else gtk_window_present(GTK_WINDOW(app.window));
		}
	}
	close(line);
	return G_SOURCE_CONTINUE;
}

static void wait_for_visitors(void)
{
	struct sockaddr_un at = meeting();
	int listener = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC | SOCK_NONBLOCK, 0);
	if (listener < 0) return;
	g_unlink(at.sun_path);
	mode_t before = umask(077);
	gboolean ready = bind(listener, (struct sockaddr *)&at, sizeof at) == 0 && listen(listener, 8) == 0;
	umask(before);
	if (ready) g_unix_fd_add(listener, G_IO_IN, visitor, NULL); else close(listener);
}

/* What the command line or AerOS asked for, as an address. */
static char *address_asked(const char *word)
{
	if (!word || !*word) return NULL;
	if (g_str_has_prefix(word, "file:///")) return g_strdup(word);
	if (word[0] == '/') return g_filename_to_uri(word, NULL, NULL);
	return address_from(word);
}

/* Whether pages can be locked in: that needs namespaces from the kernel. */
static gboolean can_sandbox(void)
{
	const char *words[] = { "bwrap", "--unshare-all", "--ro-bind", "/", "/", "--proc", "/proc", "/bin/true", NULL };
	int status = 1;
	return g_spawn_sync(NULL, (char **)words, NULL, G_SPAWN_SEARCH_PATH | G_SPAWN_STDOUT_TO_DEV_NULL | G_SPAWN_STDERR_TO_DEV_NULL,
		NULL, NULL, NULL, NULL, &status, NULL) && status == 0;
}

static gboolean closing(GtkWidget *window, GdkEvent *event, gpointer unused)
{
	(void)window; (void)event; (void)unused;
	static gint64 warned;
	guint running = downloads_running();
	if (app.inside) {
		app.leaving = running > 0;
		return app.leaving;
	}
	gint64 now = g_get_monotonic_time();
	if (!running || (warned && now - warned < 10 * G_USEC_PER_SEC)) return FALSE;
	warned = now;
	say(running == 1 ? "A download is running. Close again to stop it" : "Downloads are running. Close again to stop them");
	return TRUE;
}

static struct sockaddr_un meeting_aeros(void);

static void ended(GtkWidget *window, gpointer unused)
{
	(void)window; (void)unused;
	if (app.saver) g_source_remove(app.saver);
	save_now(NULL);
	struct sockaddr_un at = meeting(), pages = meeting_aeros();
	g_unlink(at.sun_path);
	if (app.inside) g_unlink(pages.sun_path);
	for (guint i = 0; i < app.loads->len; i++) {
		Load *load = g_ptr_array_index(app.loads, i);
		if (load->load) webkit_download_cancel(load->load);
	}
	gtk_main_quit();
}

/* ---------------------------------------------------------- inside AerOS */

/* AerOS draws the browser and this program only the pages. It hears about
 * them in reports of lines, one letter each, and sends numbered orders. Both
 * go through aeros-agent, which runs as root, on a socket of whole messages. */
#define MOST_REPORT 20000
#define MOST_ORDER 4096
#define MOST_ROWS 80

/* `text` without what would end its place in a report, cut to `most` bytes. */
static char *plain(const char *text, gsize most)
{
	char *valid = g_utf8_make_valid(text ? text : "", -1);
	if (strlen(valid) > most) {
		char *end = g_utf8_find_prev_char(valid, valid + most + 1);
		*(end ? end : valid) = 0;
	}
	for (char *c = valid; *c; c++)
		if ((guchar)*c < ' ' || *c == 0x7f) *c = ' ';
	return valid;
}

static void report_tab(GString *out, Tab *tab)
{
	enum { FRONT = 1, LOADING_NOW = 2, PRIVATE = 4, SAFE = 8, OPEN_LINE = 16, BROKEN = 32, SOUND = 64, MUTED = 128 };
	guint flags = (tab == tab_now() ? FRONT : 0) | (tab->loading ? LOADING_NOW : 0) | (tab->secret ? PRIVATE : 0)
		| (tab->kind == STOPPED ? BROKEN : 0);
	int progress = 0, zoom = 100;
	if (tab->view) {
		GTlsCertificate *certificate;
		GTlsCertificateFlags flaws = 0;
		if (webkit_web_view_get_tls_info(tab->view, &certificate, &flaws) && !flaws) flags |= SAFE;
		if (webkit_web_view_is_playing_audio(tab->view)) flags |= SOUND;
		if (webkit_web_view_get_is_muted(tab->view)) flags |= MUTED;
		progress = (int)(webkit_web_view_get_estimated_load_progress(tab->view) * 100);
		zoom = (int)lround(webkit_web_view_get_zoom_level(tab->view) / K * 100);
	}
	if (tab->address && g_str_has_prefix(tab->address, "http:")) flags |= OPEN_LINE;
	g_autofree char *host = host_of(tab->address ? tab->address : "");
	g_autofree char *site = plain(host, 80), *title = plain(tab->title, 90);
	g_string_append_printf(out, "T%u %u %d %d\t%s\t%s\n", tab->id, flags, progress, zoom, site, title);
}

static void report_rows(GString *out, char letter, GPtrArray *list, gboolean newest_first)
{
	for (guint i = 0; i < MIN(list->len, MOST_ROWS); i++) {
		Visit *visit = g_ptr_array_index(list, newest_first ? list->len - 1 - i : i);
		if (strlen(visit->address) > 400) continue;
		g_autofree char *title = plain(visit->title, 80), *address = plain(visit->address, 400);
		gsize before = out->len;
		g_string_append_printf(out, "%c%" G_GINT64_FORMAT "\t%s\t%s\n", letter, visit->when, title, address);
		if (out->len > MOST_REPORT) {
			g_string_truncate(out, before);
			return;
		}
	}
}

static gboolean tell(gpointer unused)
{
	(void)unused;
	app.telling = 0;
	if (app.line < 0) return G_SOURCE_REMOVE;
	Tab *tab = tab_now();
	g_autoptr(GString) out = g_string_new(NULL);
	gulong window = gtk_widget_get_realized(app.window) ? gdk_x11_window_get_xid(gtk_widget_get_window(app.window)) : 0;
	g_string_append_printf(out, "A%u\nP%lu %d\n", app.done, window, app.whole);
	if (tab->kind != START) {
		g_autofree char *address = plain(tab->address, MOST_ADDRESS);
		gboolean back = tab->view && webkit_web_view_can_go_back(tab->view), forward = tab->view && webkit_web_view_can_go_forward(tab->view);
		g_string_append_printf(out, "U%s\nN%d %d %d\n", address, back, forward, find_visit(app.marks, address) >= 0);
	}
	for (guint i = 0; i < app.tabs->len; i++) {
		Tab *one = g_ptr_array_index(app.tabs, i);
		if (one->kind != START) report_tab(out, one);
	}
	g_autofree char *link = plain(gtk_label_get_text(GTK_LABEL(app.hint)), 300), *message = plain(app.message, 200), *question = plain(app.ask, 300);
	if (*link) g_string_append_printf(out, "L%s\n", link);
	if (app.said) g_string_append_printf(out, "M%u\t%s\n", app.said, message);
	if (app.shows == ASK_CARD) g_string_append_printf(out, "Q%s\n", question);
	if (app.call) g_string_append_printf(out, "E%u\t%s\n", app.called, app.call);
	if (app.shows == FIND_CARD) g_string_append_printf(out, "F%d\n", app.matches);
	for (guint i = 0; i < MIN(app.loads->len, 20); i++) {
		Load *load = g_ptr_array_index(app.loads, app.loads->len - 1 - i);
		g_autofree char *base = load->path ? g_path_get_basename(load->path) : g_strdup("");
		g_autofree char *name = plain(base, 90);
		g_string_append_printf(out, "D%d %d %" G_GUINT64_FORMAT "\t%s\n", load->state,
			load->all ? (int)MIN(load->got * 100 / load->all, 100) : 0, load->got, name);
	}
	if (app.typing) report_rows(out, 'S', app.found, FALSE);
	if (app.wanted == HISTORY) report_rows(out, 'H', app.visits, FALSE);
	if (app.wanted == MARKS) report_rows(out, 'B', app.marks, FALSE);
	if (g_strcmp0(out->str, app.told) == 0) return G_SOURCE_REMOVE;
	if (send(app.line, out->str, out->len, MSG_NOSIGNAL | MSG_DONTWAIT) == (ssize_t)out->len) set_text(&app.told, out->str);
	else app.telling = g_timeout_add(50, tell, NULL);
	return G_SOURCE_REMOVE;
}

/* A page can change many things at once: one report for all of them. */
static void tell_soon(void)
{
	if (app.inside && !app.telling) app.telling = g_timeout_add(15, tell, NULL);
}

/* A key pressed in the page that is AerOS's to answer. */
static void call_aeros(const char *what)
{
	app.call = what;
	app.called++;
	tell_soon();
}

static int tab_of(const char *number)
{
	guint64 id = g_ascii_strtoull(number, NULL, 10);
	for (guint i = 0; i < app.tabs->len; i++)
		if (((Tab *)g_ptr_array_index(app.tabs, i))->id == id) return (int)i;
	return -1;
}

static void order(const char *what, const char *rest)
{
	Tab *tab = tab_now();
	int at = tab_of(rest);
	app.leaving = FALSE;
	if (g_str_equal(what, "open") || g_str_equal(what, "private") || g_str_equal(what, "go")) {
		app.typing = FALSE;
		if (!is_page(rest)) say("That address can't be opened");
		else if (*what == 'g' || tab->kind == START) {
			tab->secret |= *what == 'p' && !tab->view;
			open_address(tab, rest);
		} else new_tab(rest, *what == 'p', TRUE);
	} else if (g_str_equal(what, "show")) {
		if (at >= 0) show_tab(at);
	} else if (g_str_equal(what, "close")) {
		if (at >= 0) close_tab(at);
	} else if (g_str_equal(what, "copy")) {
		Tab *from = at >= 0 ? g_ptr_array_index(app.tabs, at) : NULL;
		g_autofree char *address = from ? g_strdup(from->address) : NULL;
		if (is_page(address)) new_tab(address, from->secret, TRUE);
	} else if (g_str_equal(what, "mute")) {
		Tab *from = at >= 0 ? g_ptr_array_index(app.tabs, at) : NULL;
		if (from && from->view) webkit_web_view_set_is_muted(from->view, !webkit_web_view_get_is_muted(from->view));
	} else if (g_str_equal(what, "back")) {
		if (tab->view) webkit_web_view_go_back(tab->view);
	} else if (g_str_equal(what, "forward")) {
		if (tab->view) webkit_web_view_go_forward(tab->view);
	} else if (g_str_equal(what, "reload")) {
		reload_page(FALSE);
	} else if (g_str_equal(what, "zoom")) {
		if (*rest == '0') set_zoom(app.zoom); else step_zoom(*rest == '-' ? -1 : 1);
	} else if (g_str_equal(what, "mark")) {
		toggle_mark();
	} else if (g_str_equal(what, "print")) {
		print_page();
	} else if (g_str_equal(what, "reopen")) {
		if (app.shut->len) {
			g_autofree char *address = g_ptr_array_steal_index(app.shut, app.shut->len - 1);
			new_tab(address, FALSE, TRUE);
		}
	} else if (g_str_equal(what, "find")) {
		if (*rest) app.shows = FIND_CARD; else if (app.shows == FIND_CARD) show_card(NO_CARD);
		gtk_entry_set_text(GTK_ENTRY(app.finder), rest);
	} else if (g_str_equal(what, "next")) {
		look_for(GTK_ENTRY(app.finder), *rest == '-' ? -1 : 1);
	} else if (g_str_equal(what, "typed")) {
		app.typing = *rest != 0;
		gtk_entry_set_text(GTK_ENTRY(app.entry), rest);
	} else if (g_str_equal(what, "answer")) {
		answer(*rest == 'y');
		show_card(NO_CARD);
	} else if (g_str_equal(what, "list")) {
		app.wanted = *rest == 'h' ? HISTORY : *rest == 'b' ? MARKS : START;
	} else if (g_str_equal(what, "clear")) {
		if (*rest) clear_some(rest); else clear_all();
	} else if (g_str_equal(what, "set")) {
		set_choice(rest);
	} else if (g_str_equal(what, "last")) {
		open_last();
	} else if (g_str_equal(what, "leave")) {
		app.leaving = TRUE;
		if (!downloads_running()) gtk_widget_destroy(app.window);
	}
}

static gboolean orders(gint line, GIOCondition condition, gpointer unused)
{
	(void)condition; (void)unused;
	char words[MOST_ORDER + 1];
	ssize_t got = recv(line, words, MOST_ORDER, MSG_DONTWAIT);
	if (got < 0 && (errno == EAGAIN || errno == EINTR)) return G_SOURCE_CONTINUE;
	if (got <= 0) {
		if (app.line == line) app.line = -1;
		close(line);
		return G_SOURCE_REMOVE;
	}
	words[got] = 0;
	g_auto(GStrv) lines = g_strsplit(words, "\n", 0);
	for (char **one = lines; *one; one++) {
		g_auto(GStrv) part = g_strsplit(*one, " ", 3);
		if (g_strv_length(part) < 2 || !g_utf8_validate(*one, -1, NULL)) continue;
		app.done = (guint32)g_ascii_strtoull(part[0], NULL, 10);
		order(part[1], part[2] ? part[2] : "");
		if (app.leaving) break;
	}
	if (gtk_main_level()) tell_soon();
	return G_SOURCE_CONTINUE;
}

/* AerOS may ask again for an engine that is slow to start. The lock stays
 * until this program ends. */
static gboolean only_one(void)
{
	g_autofree char *path = g_build_filename(g_get_user_runtime_dir(), "aeros-pages.lock", NULL);
	int lock = open(path, O_RDWR | O_CREAT | O_CLOEXEC | O_NOFOLLOW, 0600);
	return lock >= 0 && flock(lock, LOCK_EX | LOCK_NB) == 0;
}

static struct sockaddr_un meeting_aeros(void)
{
	struct sockaddr_un at = { .sun_family = AF_UNIX };
	g_snprintf(at.sun_path, sizeof at.sun_path, "%s/aeros-pages", g_get_user_runtime_dir());
	return at;
}

static gboolean agent_came(gint listener, GIOCondition condition, gpointer unused)
{
	(void)condition; (void)unused;
	int line = accept4(listener, NULL, NULL, SOCK_CLOEXEC | SOCK_NONBLOCK), room = 4 * MOST_REPORT;
	if (line < 0) return G_SOURCE_CONTINUE;
	struct ucred who = { .uid = 1 };
	socklen_t size = sizeof who;
	if (app.line >= 0 || getsockopt(line, SOL_SOCKET, SO_PEERCRED, &who, &size) != 0 || who.uid != 0) {
		close(line);
		return G_SOURCE_CONTINUE;
	}
	setsockopt(line, SOL_SOCKET, SO_SNDBUF, &room, sizeof room);
	app.line = line;
	g_clear_pointer(&app.told, g_free);
	g_unix_fd_add(line, G_IO_IN | G_IO_HUP, orders, NULL);
	tell_soon();
	return G_SOURCE_CONTINUE;
}

static void wait_for_aeros(void)
{
	struct sockaddr_un at = meeting_aeros();
	int listener = socket(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC | SOCK_NONBLOCK, 0);
	if (listener < 0) return;
	g_unlink(at.sun_path);
	mode_t before = umask(077);
	gboolean ready = bind(listener, (struct sockaddr *)&at, sizeof at) == 0 && listen(listener, 2) == 0;
	umask(before);
	if (ready) g_unix_fd_add(listener, G_IO_IN, agent_came, NULL); else close(listener);
}

static GtkWidget *drawn_area(GCallback draws, int part)
{
	GtkWidget *area = gtk_drawing_area_new();
	gtk_widget_add_events(area, GDK_BUTTON_PRESS_MASK | GDK_BUTTON_RELEASE_MASK | GDK_POINTER_MOTION_MASK
		| GDK_SCROLL_MASK | GDK_SMOOTH_SCROLL_MASK | GDK_LEAVE_NOTIFY_MASK);
	g_signal_connect(area, "draw", draws, NULL);
	g_signal_connect(area, "button-press-event", G_CALLBACK(pressed), GINT_TO_POINTER(part));
	g_signal_connect(area, "button-release-event", G_CALLBACK(released), GINT_TO_POINTER(part));
	g_signal_connect(area, "motion-notify-event", G_CALLBACK(moved), GINT_TO_POINTER(part));
	g_signal_connect(area, "leave-notify-event", G_CALLBACK(pointer_left), GINT_TO_POINTER(part));
	if (part == 1) g_signal_connect(area, "scroll-event", G_CALLBACK(wheeled), NULL);
	return area;
}

static void open_engine(void)
{
	g_autofree char *data = file_of("sites"), *cache = g_build_filename(g_get_user_cache_dir(), "aeros-web", NULL);
	g_autofree char *cookies = g_build_filename(data, "cookies", NULL), *icons = g_build_filename(cache, "icons", NULL);
	g_mkdir_with_parents(data, 0700);
	WebKitWebsiteDataManager *manager = webkit_website_data_manager_new("base-data-directory", data, "base-cache-directory", cache, NULL);
	webkit_website_data_manager_set_itp_enabled(manager, TRUE);
	app.open = webkit_web_context_new_with_website_data_manager(manager);
	webkit_web_context_set_sandbox_enabled(app.open, app.sandbox);
	webkit_web_context_set_favicon_database_directory(app.open, icons);
	webkit_cookie_manager_set_persistent_storage(webkit_web_context_get_cookie_manager(app.open), cookies, WEBKIT_COOKIE_PERSISTENT_STORAGE_SQLITE);
	g_signal_connect(app.open, "download-started", G_CALLBACK(download_started), NULL);
	app.settings = webkit_settings_new_with_settings(
		"enable-developer-extras", FALSE, "enable-write-console-messages-to-stdout", TRUE,
		"enable-back-forward-navigation-gestures", TRUE, "enable-smooth-scrolling", TRUE,
		"enable-media-stream", TRUE, "enable-dns-prefetching", FALSE,
		"hardware-acceleration-policy", WEBKIT_HARDWARE_ACCELERATION_POLICY_NEVER, NULL);
}

static void dress(void)
{
	g_autofree char *style = g_strdup_printf(
		"window{background:#141414}"
		"entry{background:none;background-image:none;border:none;box-shadow:none;outline:none;color:#f0f0f0;caret-color:#1e96f0;"
		"min-height:0;padding:0;font-family:'CH Dom Round','CH Dom','Inter Variable','DejaVu Sans';font-size:%dpx}"
		"entry selection{background:#1e5f94;color:#fff}"
		".hint{background:#262626;color:#c8c8c8;border-radius:%dpx;padding:%dpx %dpx;margin:%dpx;font-size:%dpx}",
		(int)(13.5 * K), (int)(9 * K), (int)(4 * K), (int)(10 * K), (int)(6 * K), (int)(11.5 * K));
	GtkCssProvider *provider = gtk_css_provider_new();
	gtk_css_provider_load_from_data(provider, style, -1, NULL);
	gtk_style_context_add_provider_for_screen(gdk_screen_get_default(), GTK_STYLE_PROVIDER(provider), GTK_STYLE_PROVIDER_PRIORITY_APPLICATION);
	g_object_set(gtk_settings_get_default(), "gtk-application-prefer-dark-theme", TRUE, NULL);
}

int main(int count, char **words)
{
	app.folder = g_build_filename(g_get_user_data_dir(), "aeros-web", NULL);
	g_mkdir_with_parents(app.folder, 0700);
	if (count == 2 && strcmp(words[1], "--prepare") == 0) return prepare_filter();
	app.line = -1;
	app.zoom = 1;
	app.autoplay = 1;
	app.inside = count == 2 && strcmp(words[1], "--inside") == 0;
	g_autofree char *asked = address_asked(count > 1 && !app.inside ? words[1] : NULL);
	if (app.inside) {
		if (!only_one()) return 0;
		/* A window of its own that is still open saves its things and ends. */
		for (int tries = 0; tries < 60 && handed_over("aeros:inside"); tries++) g_usleep(50000);
	} else if (handed_over(asked)) {
		return 0;
	}
	watch_console();
	gtk_init(&count, &words);
	const char *scale = g_getenv("AEROS_SCALE"); /* from aeros-run */
	K = CLAMP(scale ? g_ascii_strtod(scale, NULL) : gdk_screen_get_resolution(gdk_screen_get_default()) / 96, 1, 4);
	app.visits = read_visits("history", MOST_HISTORY);
	app.marks = read_visits("bookmarks", MOST_MARKS);
	app.loads = g_ptr_array_new_with_free_func(free_load);
	app.shut = g_ptr_array_new_with_free_func(g_free);
	app.found = g_ptr_array_new_with_free_func(free_visit);
	app.tabs = g_ptr_array_new();
	app.dragged = -1;
	for (int i = 0; i < 3; i++) app.targets[i] = g_array_new(FALSE, FALSE, sizeof(Target));
	read_last();
	read_choices();
	dress();
	app.sandbox = can_sandbox();
	if (!app.sandbox) g_warning("no namespaces: pages run without a sandbox");
	open_engine();

	app.window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
	gtk_window_set_icon_name(GTK_WINDOW(app.window), "aeros-web");
	GdkRectangle screen = { 0, 0, 1280, 800 };
	GdkMonitor *monitor = gdk_display_get_monitor(gdk_display_get_default(), 0);
	if (monitor) gdk_monitor_get_geometry(monitor, &screen);
	gtk_window_set_default_size(GTK_WINDOW(app.window), screen.width * 72 / 100, screen.height * 74 / 100);
	app.layers = gtk_overlay_new();
	GtkWidget *column = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
	app.bar = drawn_area(G_CALLBACK(draw_bar), 0);
	app.board = drawn_area(G_CALLBACK(draw_board), 1);
	app.card = drawn_area(G_CALLBACK(draw_card), 2);
	gtk_widget_set_can_focus(app.board, TRUE);
	app.pages = gtk_stack_new();
	gtk_widget_set_size_request(app.pages, (int)(420 * K), (int)(240 * K));
	gtk_container_add(GTK_CONTAINER(app.pages), app.board);
	gtk_box_pack_start(GTK_BOX(column), app.bar, FALSE, FALSE, 0);
	gtk_box_pack_start(GTK_BOX(column), app.pages, TRUE, TRUE, 0);
	gtk_container_add(GTK_CONTAINER(app.layers), column);
	app.entry = gtk_entry_new();
	app.finder = gtk_entry_new();
	gtk_entry_set_max_length(GTK_ENTRY(app.entry), MOST_ADDRESS);
	gtk_entry_set_placeholder_text(GTK_ENTRY(app.entry), "Search or enter website name");
	gtk_entry_set_placeholder_text(GTK_ENTRY(app.finder), "Find on this page");
	app.hint = gtk_label_new(NULL);
	gtk_label_set_ellipsize(GTK_LABEL(app.hint), PANGO_ELLIPSIZE_MIDDLE);
	gtk_label_set_max_width_chars(GTK_LABEL(app.hint), 90);
	gtk_style_context_add_class(gtk_widget_get_style_context(app.hint), "hint");
	gtk_widget_set_halign(app.hint, GTK_ALIGN_START);
	gtk_widget_set_valign(app.hint, GTK_ALIGN_END);
	GtkWidget *above[] = { app.entry, app.card, app.finder, app.hint };
	for (guint i = 0; i < G_N_ELEMENTS(above); i++) {
		gtk_overlay_add_overlay(GTK_OVERLAY(app.layers), above[i]);
		gtk_widget_set_no_show_all(above[i], TRUE);
	}
	gtk_overlay_set_overlay_pass_through(GTK_OVERLAY(app.layers), app.hint, TRUE);
	gtk_container_add(GTK_CONTAINER(app.window), app.layers);
	if (app.inside) gtk_window_set_decorated(GTK_WINDOW(app.window), FALSE);

	g_signal_connect(app.layers, "get-child-position", G_CALLBACK(place), NULL);
	g_signal_connect(app.window, "key-press-event", G_CALLBACK(key), NULL);
	g_signal_connect(app.window, "delete-event", G_CALLBACK(closing), NULL);
	g_signal_connect(app.window, "destroy", G_CALLBACK(ended), NULL);
	g_signal_connect(app.entry, "changed", G_CALLBACK(typed), NULL);
	g_signal_connect(app.entry, "activate", G_CALLBACK(entered), NULL);
	g_signal_connect(app.entry, "key-press-event", G_CALLBACK(entry_key), NULL);
	g_signal_connect(app.entry, "focus-out-event", G_CALLBACK(entry_left), NULL);
	g_signal_connect(app.finder, "changed", G_CALLBACK(find_typed), NULL);
	g_signal_connect(app.finder, "key-press-event", G_CALLBACK(find_key), NULL);

	add_tab(FALSE, 0);
	gtk_widget_show_all(app.window);
	load_filter();
	wait_for_visitors();
	if (app.inside) wait_for_aeros();
	if (asked) open_address(tab_now(), asked); else show_tab(0);
	gtk_main();
	return 0;
}
