/* Test-only native page zoom. Never linked into the product or its package. */
#include <gtk/gtk.h>
#include <webkit2/webkit2.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static const char *request_path, *report_path, *run_id;
static WebKitWebView *target;
static unsigned int count;
static void inspect(GtkWidget *widget, gpointer unused) {
  (void)unused;
  if (WEBKIT_IS_WEB_VIEW(widget)) { target = WEBKIT_WEB_VIEW(widget); count++; }
  else if (GTK_IS_CONTAINER(widget)) gtk_container_foreach(GTK_CONTAINER(widget), inspect, NULL);
}
static gboolean poll(gpointer unused) {
  (void)unused;
  long pid; unsigned long generation; double zoom; char extra;
  FILE *input = fopen(request_path, "r");
  if (!input) return G_SOURCE_CONTINUE;
  int valid = fscanf(input, "%ld %lu %lf %c", &pid, &generation, &zoom, &extra);
  fclose(input);
  if (valid != 3 || pid != (long)getpid() || !generation ||
      (zoom != 1 && zoom != 1.25 && zoom != 1.5 && zoom != 2)) return G_SOURCE_CONTINUE;
  count = 0; target = NULL;
  GList *windows = gtk_window_list_toplevels();
  for (GList *item = windows; item; item = item->next) inspect(GTK_WIDGET(item->data), NULL);
  g_list_free(windows);
  if (!count) return G_SOURCE_CONTINUE;
  char *temporary = g_strdup_printf("%s.tmp", report_path);
  FILE *output = fopen(temporary, "w");
  if (output) {
    if (count != 1) fprintf(output, "{\"error\":\"ambiguous-webviews\",\"count\":%u}\n", count);
    else {
      if (webkit_web_view_get_zoom_level(target) != zoom) webkit_web_view_set_zoom_level(target, zoom);
      GtkWidget *widget = GTK_WIDGET(target);
      fprintf(output, "{\"run\":\"%s\",\"generation\":%lu,\"target\":\"%p\",\"count\":1,\"pid\":%ld,\"zoom\":%.2f,\"text_only\":%s,\"gtk_scale\":%d,\"allocated_width\":%d,\"allocated_height\":%d}\n",
        run_id, generation, (void *)target, pid, webkit_web_view_get_zoom_level(target),
        webkit_settings_get_zoom_text_only(webkit_web_view_get_settings(target)) ? "true" : "false",
        gtk_widget_get_scale_factor(widget), gtk_widget_get_allocated_width(widget), gtk_widget_get_allocated_height(widget));
    }
    fclose(output); rename(temporary, report_path);
  }
  g_free(temporary);
  return G_SOURCE_CONTINUE;
}
__attribute__((constructor)) static void initialize(void) {
  char executable[4096];
  ssize_t size = readlink("/proc/self/exe", executable, sizeof(executable) - 1);
  const char *expected = getenv("HEED_GUI_ZOOM_EXE"), *owner = getenv("HEED_GUI_ZOOM_OWNER");
  if (size < 0 || !expected || !owner) return;
  executable[size] = 0;
  if (strcmp(executable, expected) != 0) return;
  request_path = getenv("HEED_GUI_ZOOM_REQUEST"); report_path = getenv("HEED_GUI_ZOOM_REPORT"); run_id = getenv("HEED_GUI_ZOOM_RUN");
  if (!request_path || !report_path || !run_id || strlen(run_id) != 32 || strspn(run_id,"0123456789abcdef") != 32) return;
  /* Exclusively claim one actual PID; matching helpers/second launches cannot
     register callbacks. Different executables return before this point. */
  int fd = open(owner, O_WRONLY | O_CREAT | O_EXCL, 0600);
  if (fd < 0) return;
  char value[32]; int length = snprintf(value, sizeof(value), "%ld\n", (long)getpid());
  if (write(fd, value, (size_t)length) != length) { close(fd); return; }
  close(fd);
  g_timeout_add(100, poll, NULL);
}
