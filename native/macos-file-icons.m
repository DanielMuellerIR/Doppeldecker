// Finder-Dateitypsymbole, ohne den Dateipfad zu öffnen oder eine Vorschau
// anzufordern. So funktioniert dieselbe Zuordnung auch für Servereinträge.
#import <AppKit/AppKit.h>
#import <ImageIO/ImageIO.h>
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

// Nur bereits gebundene Daten an ImageIO übergeben. Weder Dateipfade noch
// eingebettete Verweise werden zum Öffnen einer weiteren Datei verwendet.
size_t dd_thumbnail(const uint8_t *bytes, size_t length, uint8_t *output, size_t capacity) {
    @autoreleasepool {
        NSData *data = [NSData dataWithBytesNoCopy:(void *)bytes length:length freeWhenDone:NO];
        CGImageSourceRef source = CGImageSourceCreateWithData((__bridge CFDataRef)data, NULL);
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
            if (!(width > 0 && height > 0 && width * height <= 64000000)) return 0;
            NSDictionary *options = @{
                (__bridge NSString *)kCGImageSourceCreateThumbnailFromImageAlways: @YES,
                (__bridge NSString *)kCGImageSourceCreateThumbnailWithTransform: @YES,
                (__bridge NSString *)kCGImageSourceThumbnailMaxPixelSize: @40,
            };
            image = CGImageSourceCreateThumbnailAtIndex(source, 0, (__bridge CFDictionaryRef)options);
            if (!image) return 0;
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
            CFRelease(source);
        }
    }
}
