/* Host oracle for the legacy LittleFS C source. */
#include "lfs.h"
#include <stdio.h>
#include <string.h>

#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#endif

enum { block_size = 4096, block_count = 448, max_depth = 32 };
static unsigned char image[block_count * block_size];

static int read_block(const struct lfs_config *config, lfs_block_t block,
        lfs_off_t offset, void *out, lfs_size_t size)
{
    (void)config;
    if (block >= block_count || offset > block_size || size > block_size - offset)
        return LFS_ERR_IO;
    memcpy(out, &image[block * block_size + offset], size);
    return 0;
}

#ifndef LFS_READONLY
static int prog_block(const struct lfs_config *config, lfs_block_t block,
        lfs_off_t offset, const void *data, lfs_size_t size)
{
    (void)config;
    if (block >= block_count || offset > block_size || size > block_size - offset)
        return LFS_ERR_IO;
    unsigned char *destination = &image[block * block_size + offset];
    const unsigned char *source = data;
    for (lfs_size_t i = 0; i < size; i++)
        destination[i] &= source[i];
    return 0;
}

static int erase_block(const struct lfs_config *config, lfs_block_t block)
{
    (void)config;
    if (block >= block_count)
        return LFS_ERR_IO;
    memset(&image[block * block_size], 0xff, block_size);
    return 0;
}

static int sync_blocks(const struct lfs_config *config)
{
    (void)config;
    return 0;
}

/* Produce a known C-written file spanning inline and CTZ thresholds. */
static int mutate(lfs_t *fs)
{
    int result = lfs_mkdir(fs, "/phase3-c-oracle");
    if (result < 0)
        return result;
    lfs_file_t file;
    result = lfs_file_open(fs, &file, "/phase3-c-oracle/input",
            LFS_O_WRONLY | LFS_O_CREAT | LFS_O_EXCL);
    if (result < 0)
        return result;
    unsigned char pattern[block_size + 37];
    for (size_t i = 0; i < sizeof pattern; i++)
        pattern[i] = (unsigned char)(i % 251);
    lfs_ssize_t written = lfs_file_write(fs, &file, pattern, sizeof pattern);
    if (written == sizeof pattern)
        result = lfs_file_truncate(fs, &file, sizeof pattern - 7);
    else
        result = LFS_ERR_IO;
    int closed = lfs_file_close(fs, &file);
    if (result < 0 || closed < 0)
        return result < 0 ? result : closed;
    return lfs_rename(fs, "/phase3-c-oracle/input", "/phase3-c-oracle/output");
}
#endif
/* Emit a type byte, a NUL-terminated path, and a little-endian size. */
static int record(int type, const char *path, lfs_size_t size)
{
    unsigned char length[] = {
        (unsigned char)size, (unsigned char)(size >> 8),
        (unsigned char)(size >> 16), (unsigned char)(size >> 24),
    };
    size_t path_length = strlen(path) + 1;
    if (putchar(type) == EOF || fwrite(path, 1, path_length, stdout) != path_length
            || fwrite(length, 1, sizeof length, stdout) != sizeof length)
        return LFS_ERR_IO;
    return 0;
}

static int dump_file(lfs_t *fs, const char *path, lfs_size_t size)
{
    int result = record('F', path, size);
    if (result < 0)
        return result;
    lfs_file_t file;
    result = lfs_file_open(fs, &file, path, LFS_O_RDONLY);
    if (result < 0)
        return result;
    unsigned char buffer[4096];
    while (size > 0) {
        lfs_size_t chunk = size < sizeof buffer ? size : sizeof buffer;
        lfs_ssize_t read = lfs_file_read(fs, &file, buffer, chunk);
        if (read != (lfs_ssize_t)chunk || fwrite(buffer, 1, chunk, stdout) != chunk) {
            result = LFS_ERR_IO;
            break;
        }
        size -= chunk;
    }
    int closed = lfs_file_close(fs, &file);
    return result < 0 ? result : closed;
}

static int dump_dir(lfs_t *fs, char *path, size_t capacity, unsigned depth)
{
    if (depth > max_depth)
        return LFS_ERR_INVAL;
    lfs_dir_t dir;
    int result = lfs_dir_open(fs, &dir, path[0] ? path : "/");
    if (result < 0)
        return result;

    size_t parent_length = strlen(path);
    struct lfs_info entry;
    while ((result = lfs_dir_read(fs, &dir, &entry)) > 0) {
        if (!strcmp(entry.name, ".") || !strcmp(entry.name, ".."))
            continue;
        int length = snprintf(path + parent_length, capacity - parent_length, "/%s", entry.name);
        if (length < 0 || (size_t)length >= capacity - parent_length) {
            result = LFS_ERR_NAMETOOLONG;
            break;
        }
        if (entry.type == LFS_TYPE_DIR) {
            result = record('D', path, 0);
            if (!result)
                result = dump_dir(fs, path, capacity, depth + 1);
        } else if (entry.type == LFS_TYPE_REG) {
            result = dump_file(fs, path, entry.size);
        } else {
            result = LFS_ERR_CORRUPT;
        }
        path[parent_length] = 0;
        if (result < 0)
            break;
    }
    int closed = lfs_dir_close(fs, &dir);
    return result < 0 ? result : closed;
}

int main(int argc, char **argv)
{
    int write_image = 0;
#ifndef LFS_READONLY
    if (argc == 2 && !strcmp(argv[1], "--mutate"))
        write_image = 1;
#else
    (void)argv;
#endif
    if (argc != 1 && !write_image)
        return 1;

#ifdef _WIN32
    if (_setmode(_fileno(stdin), _O_BINARY) < 0 || _setmode(_fileno(stdout), _O_BINARY) < 0)
        return 1;
#endif
    if (fread(image, 1, sizeof image, stdin) != sizeof image || fgetc(stdin) != EOF || ferror(stdin))
        return 1;

    const struct lfs_config config = {
        .read = read_block,
#ifndef LFS_READONLY
        .prog = prog_block,
        .erase = erase_block,
        .sync = sync_blocks,
#endif
        .read_size = 1,
        .prog_size = 256,
        .block_size = block_size,
        .block_count = block_count,
        .block_cycles = 500,
        .cache_size = 256,
        .lookahead_size = 32,
    };
    lfs_t fs;
    int result = lfs_mount(&fs, &config);
    if (result == 0) {
        char path[(max_depth + 1) * (LFS_NAME_MAX + 1) + 1] = {0};
#ifndef LFS_READONLY
        if (write_image)
            result = mutate(&fs);
        else
#endif
            result = dump_dir(&fs, path, sizeof path, 0);
        int unmounted = lfs_unmount(&fs);
        if (!result)
            result = unmounted;
    }
    if (!result && write_image && fwrite(image, 1, sizeof image, stdout) != sizeof image)
        result = LFS_ERR_IO;
    if (result < 0 || fflush(stdout) == EOF) {
        fprintf(stderr, "C oracle failed: %d\n", result);
        return 1;
    }
    return 0;
}
