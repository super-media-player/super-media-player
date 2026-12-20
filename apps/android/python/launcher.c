// Starts yt-dlp: mpv runs this like the desktop's yt-dlp program, with the same
// arguments. Android only lets an app run programs that came in its package as
// lib*.so, so this one is called libytdlp.so. Where Python's files are is in
// the environment (src/ytdl.rs).
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

int Py_BytesMain(int argc, char **argv);

int main(int argc, char **argv) {
    // The folder with yt-dlp's __main__.py: the packaged one, or a newer one
    // that update.py put behind this link. The real path, because the link may
    // lead elsewhere while this one still runs.
    char *program = getenv("SMP_YTDLP");
    char *newer = getenv("SMP_YTDLP_NEW");
    char folder[PATH_MAX], file[PATH_MAX + 16];
    if (newer && *newer && realpath(newer, folder)) {
        snprintf(file, sizeof file, "%s/__main__.py", folder);
        if (access(file, R_OK) == 0) program = folder;
    }
    char **args = calloc((size_t)argc + 2, sizeof *args);
    if (!args || !program) return 1;
    args[0] = argv[0];
    args[1] = program;
    for (int i = 1; i < argc; i++) args[i + 1] = argv[i];
    return Py_BytesMain(argc + 1, args);
}
