// Nur für die Demo-Aufnahmen. AppKit liefert dieselben Typbilder wie in der
// installierten App. Die einzelnen Icons werden nicht im Projekt abgelegt.
#import <AppKit/AppKit.h>

extern size_t dd_file_icon(const char *key, char *output, size_t capacity);

int main(int argc, const char **argv) {
    @autoreleasepool {
        char buffer[16384];
        for (int i = 1; i < argc; ++i) {
            size_t length = dd_file_icon(argv[i], buffer, sizeof(buffer));
            fwrite(buffer, 1, length, stdout);
            putchar('\n');
        }
    }
}
