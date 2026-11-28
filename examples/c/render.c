/* Renders one sound of a sound archive to raw interleaved stereo 32-bit floats; `cargo xtask c-example` builds and checks it. */

#include <stdio.h>
#include <stdlib.h>

#include "sarkit.h"

#define BLOCK_FRAMES 1024

static int check(SarkitStatus status, const char *what) {
    if (status == SARKIT_OK) {
        return 0;
    }
    const char *detail = sarkit_last_error();
    fprintf(stderr, "%s: %s: %s\n", what, sarkit_status_string(status), detail ? detail : "");
    return 1;
}

static unsigned char *read_file(const char *path, size_t *len) {
    FILE *f = fopen(path, "rb");
    if (!f) {
        return NULL;
    }
    unsigned char *data = NULL;
    size_t size = 0;
    size_t cap = 0;
    for (;;) {
        if (size == cap) {
            cap = cap ? cap * 2 : 65536;
            unsigned char *grown = realloc(data, cap);
            if (!grown) {
                free(data);
                fclose(f);
                return NULL;
            }
            data = grown;
        }
        size_t n = fread(data + size, 1, cap - size, f);
        size += n;
        if (n == 0) {
            break;
        }
    }
    fclose(f);
    *len = size;
    return data;
}

int main(int argc, char **argv) {
    if (argc != 5) {
        fprintf(stderr, "usage: %s <archive> <sound> <frames> <out.raw>\n", argv[0]);
        return 2;
    }
    size_t len = 0;
    unsigned char *data = read_file(argv[1], &len);
    if (!data) {
        fprintf(stderr, "cannot read %s\n", argv[1]);
        return 1;
    }

    SarkitArchive *archive = NULL;
    int failed = check(sarkit_archive_load(data, len, &archive), "load");
    free(data);
    if (failed) {
        return 1;
    }

    uint32_t index = 0;
    SarkitEngine *engine = NULL;
    if (check(sarkit_archive_find_sound(archive, argv[2], &index), "find") ||
        check(sarkit_engine_new(archive, NULL, &engine), "engine")) {
        sarkit_archive_free(archive);
        return 1;
    }
    /* The engine keeps the archive alive on its own. */
    sarkit_archive_free(archive);

    SarkitHandle handle = 0;
    FILE *out = fopen(argv[4], "wb");
    if (!out) {
        fprintf(stderr, "cannot write %s\n", argv[4]);
        sarkit_engine_free(engine);
        return 1;
    }
    failed = check(sarkit_engine_play(engine, index, &handle), "play");

    static float block[BLOCK_FRAMES * 2];
    size_t left = strtoul(argv[3], NULL, 10);
    while (!failed && left > 0) {
        size_t n = left < BLOCK_FRAMES ? left : BLOCK_FRAMES;
        failed = check(sarkit_engine_render(engine, block, n), "render");
        if (!failed && fwrite(block, sizeof(float), n * 2, out) != n * 2) {
            fprintf(stderr, "cannot write %s\n", argv[4]);
            failed = 1;
        }
        left -= n;
    }

    sarkit_engine_free(engine);
    if (fclose(out) != 0) {
        failed = 1;
    }
    return failed;
}
