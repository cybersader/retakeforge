/* Build-time read-back of the exact shared libraries selected for linkage (Linux only). */
#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>

typedef const char *(*query)(void);

static void print_query(void *lib, const char *name) {
    query get = (query)dlsym(lib, name);
    const char *value = get ? get() : NULL;
    if (!value) {
        fprintf(stderr, "Could not read %s\n", name);
        exit(1);
    }
    puts(value);
}

int main(int argc, char **argv) {
    static const char *const config[] = {"avutil_configuration", "avcodec_configuration", "avformat_configuration"};
    static const char *const license[] = {"avutil_license", "avcodec_license", "avformat_license"};
    if (argc != 4) return 1;
    for (int i = 0; i < 3; ++i) {
        void *lib = dlopen(argv[i + 1], RTLD_NOW | RTLD_LOCAL);
        if (!lib) {
            fprintf(stderr, "%s\n", dlerror());
            return 1;
        }
        if (i == 0) print_query(lib, "av_version_info");
        print_query(lib, config[i]);
        print_query(lib, license[i]);
    }
    return 0;
}
