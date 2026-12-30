// Finder-Dateitypsymbole, ohne den Dateipfad zu öffnen oder eine Vorschau
// anzufordern. So funktioniert dieselbe Zuordnung auch für Servereinträge.
#import <AppKit/AppKit.h>
#import <ImageIO/ImageIO.h>
#include <errno.h>
#include <math.h>
#include <sandbox.h>
#include <unistd.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>

static size_t dd_copy_utf8(NSString *text, char *output, size_t capacity) {
    if (!text) return 0;
    NSData *data = [text dataUsingEncoding:NSUTF8StringEncoding];
    if (!data || data.length == 0 || data.length > capacity) return 0;
    [data getBytes:output length:data.length];
    return data.length;
}

size_t dd_file_icon(const char *key, char *output, size_t capacity) {
    @autoreleasepool {
        @try {
            NSString *suffix = [NSString stringWithUTF8String:key];
            UTType *type = [suffix isEqualToString:@":folder"] ? UTTypeFolder :
                           [suffix isEqualToString:@":file"] ? UTTypeData :
                           [UTType typeWithFilenameExtension:suffix];
            if (!type || type.dynamic) return 0;
            NSImage *icon = [NSWorkspace.sharedWorkspace iconForContentType:type];
            NSBitmapImageRep *bitmap = [[NSBitmapImageRep alloc]
                initWithBitmapDataPlanes:NULL pixelsWide:40 pixelsHigh:40
                bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES isPlanar:NO
                colorSpaceName:NSDeviceRGBColorSpace bytesPerRow:0 bitsPerPixel:0];
            NSGraphicsContext *context = [NSGraphicsContext graphicsContextWithBitmapImageRep:bitmap];
            if (!icon || !context) return 0;
            [NSGraphicsContext saveGraphicsState];
            @try {
                NSGraphicsContext.currentContext = context;
                [icon drawInRect:NSMakeRect(0, 0, 40, 40) fromRect:NSZeroRect
                       operation:NSCompositingOperationCopy fraction:1.0];
            } @finally {
                [NSGraphicsContext restoreGraphicsState];
            }
            NSData *png = [bitmap representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
            NSData *data = [png base64EncodedDataWithOptions:0];
            if (data.length > capacity) return 0;
            [data getBytes:output length:data.length];
            return data.length;
        } @catch (NSException *exception) {
            // Ein fehlerhaftes Systemicon darf die Dateiliste nicht blockieren.
            return 0;
        }
    }
}

// Schlägt ausschließlich im statischen macOS-Systembundle nach. Kein
// Benutzerpfad wird an NSFileManager/lstat/statfs übergeben (keine TOCTOU-
// Symlink-Umlenkung und keine Cloud-Hydratation).
size_t dd_system_folder_name(const char *raw_name, char *output, size_t capacity) {
    @autoreleasepool {
        @try {
            NSString *key = [NSString stringWithUTF8String:raw_name];
            if (!key.length) return 0;
            static NSBundle *systemBundle = nil;
            static dispatch_once_t onceToken;
            dispatch_once(&onceToken, ^{
                systemBundle = [NSBundle bundleWithPath:@"/System/Library/CoreServices/SystemFolderLocalizations"];
            });
            if (!systemBundle) return 0;
            NSArray<NSString *> *matched = [NSBundle preferredLocalizationsFromArray:systemBundle.localizations
                                                                      forPreferences:NSLocale.preferredLanguages];
            for (NSString *lang in matched) {
                NSURL *url = [systemBundle URLForResource:@"SystemFolderLocalizations"
                                            withExtension:@"strings"
                                             subdirectory:nil
                                             localization:lang];
                if (!url) continue;
                NSDictionary *table = [NSDictionary dictionaryWithContentsOfURL:url];
                id value = table[key];
                if ([value isKindOfClass:[NSString class]] && ((NSString *)value).length > 0) {
                    return dd_copy_utf8((NSString *)value, output, capacity);
                }
            }
            return 0;
        } @catch (NSException *exception) {
            return 0;
        }
    }
}

// Liefert die bevorzugten macOS-Sprachkennungen in Prioritätsreihenfolge
// (zeilengetrennt, z. B. "de_DE\nde-DE\nde\nen"), damit .localized-Ordner nur
// die erste passende .strings-Datei lesen müssen.
size_t dd_preferred_languages(char *output, size_t capacity) {
    @autoreleasepool {
        @try {
            NSMutableArray<NSString *> *candidates = [NSMutableArray array];
            NSMutableSet<NSString *> *seen = [NSMutableSet set];
            void (^add)(NSString *) = ^(NSString *code) {
                if (code.length > 0 && ![seen containsObject:code]) {
                    [seen addObject:code];
                    [candidates addObject:code];
                }
            };
            for (NSString *lang in NSLocale.preferredLanguages) {
                NSString *underscore = [lang stringByReplacingOccurrencesOfString:@"-" withString:@"_"];
                add(underscore);
                add(lang);
                NSArray<NSString *> *parts = [underscore componentsSeparatedByString:@"_"];
                if (parts.count > 1) {
                    add(parts.firstObject);
                }
                if (candidates.count >= 24) break;
            }
            add(@"en");
            NSString *joined = [candidates componentsJoinedByString:@"\n"];
            return dd_copy_utf8(joined, output, capacity);
        } @catch (NSException *exception) {
            return 0;
        }
    }
}

// Liefert die aktuelle regionale macOS-Locale-Kennung (z. B. "de_DE" oder "en_GB")
// getrennt von der bevorzugten UI-Sprache.
size_t dd_current_regional_locale(char *output, size_t capacity) {
    @autoreleasepool {
        @try {
            NSString *identifier = NSLocale.currentLocale.localeIdentifier;
            return dd_copy_utf8(identifier, output, capacity);
        } @catch (NSException *exception) {
            return 0;
        }
    }
}

// Parst eine bereits descriptor-gebunden eingelesene .strings-Datei im Speicher.
size_t dd_localized_strings_lookup(const uint8_t *bytes, size_t length, const char *key_utf8, char *output, size_t capacity) {
    @autoreleasepool {
        @try {
            NSString *key = [NSString stringWithUTF8String:key_utf8];
            if (!key.length || !bytes || length == 0) return 0;
            NSData *data = [NSData dataWithBytesNoCopy:(void *)bytes length:length freeWhenDone:NO];
            id plist = [NSPropertyListSerialization propertyListWithData:data
                                                                 options:NSPropertyListImmutable
                                                                  format:NULL
                                                                   error:NULL];
            if (![plist isKindOfClass:[NSDictionary class]]) return 0;
            id value = ((NSDictionary *)plist)[key];
            if (![value isKindOfClass:[NSString class]] || ((NSString *)value).length == 0) return 0;
            return dd_copy_utf8((NSString *)value, output, capacity);
        } @catch (NSException *exception) {
            return 0;
        }
    }
}

// Beide Eingabewege übergeben ImageIO ausschließlich gebundene Daten.
static size_t dd_raster_source(CGImageSourceRef source, uint8_t *output,
                              size_t capacity, NSUInteger maxSide, double maxPixels) {
    @autoreleasepool {
        if (!source) return 0;
        CGImageRef image = NULL;
        CGImageDestinationRef destination = NULL;
        @try {
            NSString *type = (__bridge NSString *)CGImageSourceGetType(source);
            if (!type || ![@[@"com.apple.icns", @"public.jpeg", @"public.png", @"public.heic", @"public.heif", @"public.avif",
                           @"org.webmproject.webp", @"com.compuserve.gif", @"public.tiff"] containsObject:type]) return 0;
            NSDictionary *properties = CFBridgingRelease(CGImageSourceCopyPropertiesAtIndex(source, 0, NULL));
            double width = [properties[(__bridge NSString *)kCGImagePropertyPixelWidth] doubleValue];
            double height = [properties[(__bridge NSString *)kCGImagePropertyPixelHeight] doubleValue];
            if (!(width > 0 && height > 0 && width * height <= maxPixels)) return 0;
            NSDictionary *options = @{
                (__bridge NSString *)kCGImageSourceCreateThumbnailFromImageAlways: @YES,
                (__bridge NSString *)kCGImageSourceCreateThumbnailWithTransform: @YES,
                (__bridge NSString *)kCGImageSourceThumbnailMaxPixelSize: @(maxSide),
            };
            image = CGImageSourceCreateThumbnailAtIndex(source, 0, (__bridge CFDictionaryRef)options);
            if (!image || CGImageGetWidth(image) > maxSide || CGImageGetHeight(image) > maxSide) return 0;
            NSMutableData *png = [NSMutableData data];
            destination = CGImageDestinationCreateWithData((__bridge CFMutableDataRef)png, CFSTR("public.png"), 1, NULL);
            if (!destination) return 0;
            CGImageDestinationAddImage(destination, image, NULL);
            if (!CGImageDestinationFinalize(destination) || png.length > capacity) return 0;
            [png getBytes:output length:png.length];
            return png.length;
        } @catch (NSException *exception) {
            return 0;
        } @finally {
            if (destination) CFRelease(destination);
            if (image) CGImageRelease(image);
        }
    }
}

static size_t dd_raster_thumbnail(const uint8_t *bytes, size_t length, uint8_t *output,
                                  size_t capacity, NSUInteger maxSide, double maxPixels) {
    @autoreleasepool {
        NSData *data = [NSData dataWithBytesNoCopy:(void *)bytes length:length freeWhenDone:NO];
        CGImageSourceRef source = CGImageSourceCreateWithData((__bridge CFDataRef)data, NULL);
        if (!source) return 0;
        size_t used = dd_raster_source(source, output, capacity, maxSide, maxPixels);
        CFRelease(source);
        return used;
    }
}

size_t dd_thumbnail(const uint8_t *bytes, size_t length, uint8_t *output, size_t capacity) {
    return dd_raster_thumbnail(bytes, length, output, capacity, 40, 64000000);
}

// CoreGraphics zeichnet lediglich die Seite. Aktionen, eingebettete Dateien
// und Weblinks werden weder ausgewertet noch an den WebView weitergegeben.
static size_t dd_pdf_page(CGPDFDocumentRef pdf, size_t index, size_t maxSide,
                          size_t *pageCount, uint8_t *output, size_t capacity) {
    @autoreleasepool {
        CGContextRef context = NULL;
        CGImageRef image = NULL;
        CGImageDestinationRef destination = NULL;
        @try {
            if (CGPDFDocumentIsEncrypted(pdf) && !CGPDFDocumentIsUnlocked(pdf)) return 0;
            *pageCount = CGPDFDocumentGetNumberOfPages(pdf);
            if (index == 0 || index > *pageCount) return 0;
            CGPDFPageRef page = CGPDFDocumentGetPage(pdf, index);
            if (!page) return 0;
            CGRect box = CGPDFPageGetBoxRect(page, kCGPDFCropBox);
            double width = CGRectGetWidth(box);
            double height = CGRectGetHeight(box);
            if (!(isfinite(width) && isfinite(height) && width > 0 && height > 0)) return 0;
            int angle = CGPDFPageGetRotationAngle(page);
            if (angle % 180 != 0) {
                double swap = width;
                width = height;
                height = swap;
            }
            double scale = fmin(2, (double)maxSide / fmax(width, height));
            size_t pixelsW = (size_t)fmin((double)maxSide, fmax(1, ceil(width * scale)));
            size_t pixelsH = (size_t)fmin((double)maxSide, fmax(1, ceil(height * scale)));
            CGColorSpaceRef colors = CGColorSpaceCreateDeviceRGB();
            if (!colors) return 0;
            context = CGBitmapContextCreate(NULL, pixelsW, pixelsH, 8, 0, colors,
                                            (CGBitmapInfo)kCGImageAlphaNoneSkipLast);
            CGColorSpaceRelease(colors);
            if (!context) return 0;
            CGRect bounds = CGRectMake(0, 0, pixelsW, pixelsH);
            CGContextSetRGBFillColor(context, 1, 1, 1, 1);
            CGContextFillRect(context, bounds);
            CGContextConcatCTM(context, CGPDFPageGetDrawingTransform(page, kCGPDFCropBox,
                                                                      bounds, 0, true));
            CGContextDrawPDFPage(context, page);
            image = CGBitmapContextCreateImage(context);
            if (!image) return 0;
            NSMutableData *png = [NSMutableData data];
            destination = CGImageDestinationCreateWithData((__bridge CFMutableDataRef)png,
                                                            CFSTR("public.png"), 1, NULL);
            if (!destination) return 0;
            CGImageDestinationAddImage(destination, image, NULL);
            if (!CGImageDestinationFinalize(destination) || png.length > capacity) return 0;
            [png getBytes:output length:png.length];
            return png.length;
        } @catch (NSException *exception) {
            return 0;
        } @finally {
            if (destination) CFRelease(destination);
            if (image) CGImageRelease(image);
            if (context) CGContextRelease(context);
        }
    }
}

// Kein CFURL und kein linearer Eingabepuffer. Der Systemdecoder holt nur
// positionierte Bereiche des vom Elternprozess gehaltenen Deskriptors.
static size_t dd_preview_pread(void *info, void *buffer, off_t offset, size_t count) {
    int fd = (int)(intptr_t)info;
    if (offset < 0 || count > SSIZE_MAX || (uint64_t)offset > INT64_MAX - count) return 0;
    size_t read = 0;
    while (read < count) {
        ssize_t part = pread(fd, (uint8_t *)buffer + read, count - read, offset + (off_t)read);
        if (part > 0) read += (size_t)part;
        else if (part == 0 || errno != EINTR) break;
    }
    return read;
}

static CGDataProviderRef dd_preview_fd_provider(int fd, off_t length) {
    const CGDataProviderDirectCallbacks callbacks = {
        .version = 0,
        .getBytesAtPosition = dd_preview_pread,
    };
    return CGDataProviderCreateDirect((void *)(intptr_t)fd, length, &callbacks);
}

size_t dd_preview_fd_raster(int fd, off_t length, uint8_t *output, size_t capacity) {
    @autoreleasepool {
        CGDataProviderRef provider = dd_preview_fd_provider(fd, length);
        if (!provider) return 0;
        CGImageSourceRef source = CGImageSourceCreateWithDataProvider(provider, NULL);
        CGDataProviderRelease(provider);
        if (!source) return 0;
        size_t used = dd_raster_source(source, output, capacity, 1400, 64000000);
        if (!used) used = dd_raster_source(source, output, capacity, 768, 64000000);
        CFRelease(source);
        return used;
    }
}

CGPDFDocumentRef dd_preview_fd_pdf_open(int fd, off_t length) {
    CGDataProviderRef provider = dd_preview_fd_provider(fd, length);
    if (!provider) return NULL;
    CGPDFDocumentRef pdf = CGPDFDocumentCreateWithProvider(provider);
    CGDataProviderRelease(provider);
    return pdf;
}

size_t dd_preview_fd_pdf_page(CGPDFDocumentRef pdf, size_t index, size_t *pageCount,
                             uint8_t *output, size_t capacity) {
    size_t used = dd_pdf_page(pdf, index, 1280, pageCount, output, capacity);
    if (!used && index <= *pageCount) {
        used = dd_pdf_page(pdf, index, 768, pageCount, output, capacity);
    }
    return used;
}

void dd_preview_fd_pdf_close(CGPDFDocumentRef pdf) {
    CGPDFDocumentRelease(pdf);
}

int dd_preview_sandbox(int heif) {
    // Ausschließlich der Kindprozess. Eingabe und Ausgabe sind geerbt. Die
    // erlaubten Systempfade dienen Codecs, Farbprofilen und PDF-Schriften.
    const char base[] =
        "(version 1) (deny default) "
        "(allow file-read-metadata) "
        "(allow file-read-data (subpath \"/System/Library\") (subpath \"/usr/lib\") "
        " (subpath \"/Library/Fonts\") (subpath \"/private/var/db/fontregistry\")) "
        "(allow sysctl-read) "
        "(allow mach-lookup (global-name \"com.apple.fonts\") (global-name \"com.apple.fontd\"))";
    // ImageIO verwendet für HEIC und AVIF den OS-eigenen Videodecoder und
    // IOSurface. Ausschließlich dieser Pfad darf deren Dienste öffnen. Der
    // Decoder bekommt erst nach der Prüfung der Bildabmessungen Arbeit.
    const char heifServices[] =
        "(allow file-map-executable (subpath \"/System/Library\") (subpath \"/usr/lib\"))"
        "(allow mach-lookup (global-name \"com.apple.coremedia.videodecoder\")"
        " (xpc-service-name \"com.apple.coremedia.videodecoder\")"
        " (global-name \"com.apple.trustd.agent\"))"
        "(allow iokit-open-service (iokit-registry-entry-class \"IOSurfaceRoot\"))"
        "(allow iokit-open-user-client (iokit-user-client-class \"IOSurfaceRootUserClient\" \"IOSurfaceSendRight\"))";
    char profile[sizeof(base) + sizeof(heifServices)];
    snprintf(profile, sizeof(profile), "%s%s", base, heif ? heifServices : "");
    // Die System-API ist auf macOS weiter vorhanden. Ein Fehler startet
    // bewusst keinen Decoder ohne Prozessschutz.
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    char *error = NULL;
    int result = sandbox_init(profile, 0, &error);
    if (error) sandbox_free_error(error);
    return result;
#pragma clang diagnostic pop
}
