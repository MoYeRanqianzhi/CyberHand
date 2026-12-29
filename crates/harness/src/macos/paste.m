// Read the macOS pasteboard only in response to Paste. Prefer file URLs
// over their icon previews and plain text over rich text when text-only
// fields are active. No application receives synthesized Copy keystrokes.
#import <AppKit/AppKit.h>
#import <ImageIO/ImageIO.h>

static NSData *pngFromTiff(NSData *data) {
    if (!data.length || data.length > (32 << 20)) return nil;
    CGImageSourceRef source = CGImageSourceCreateWithData((__bridge CFDataRef)data,NULL);
    if (!source) return nil;
    NSDictionary *info = CFBridgingRelease(CGImageSourceCopyPropertiesAtIndex(source,0,NULL));
    uint64_t w=[info[(__bridge id)kCGImagePropertyPixelWidth] unsignedLongLongValue];
    uint64_t h=[info[(__bridge id)kCGImagePropertyPixelHeight] unsignedLongLongValue];
    CGImageRef image = (w && h && w<=8192 && h<=8192 && w*h<=20000000) ?
        CGImageSourceCreateImageAtIndex(source,0,NULL) : NULL;
    CFRelease(source);
    if (!image) return nil;
    NSMutableData *png = [NSMutableData data];
    CGImageDestinationRef output=CGImageDestinationCreateWithData((__bridge CFMutableDataRef)png,CFSTR("public.png"),1,NULL);
    bool ok=false;
    if (output) {
        CGImageDestinationAddImage(output,image,NULL);
        ok=CGImageDestinationFinalize(output);
        CFRelease(output);
    }
    CGImageRelease(image);
    return ok ? png : nil;
}

void *ch_paste(bool textOnly,int *kind,size_t *len) {
    @autoreleasepool {
        NSPasteboard *board = NSPasteboard.generalPasteboard;
        NSInteger generation=board.changeCount;
        NSData *data=nil;
        *kind=0;
        if (!textOnly) {
            NSArray *urls = [board readObjectsForClasses:@[NSURL.class]
                options:@{NSPasteboardURLReadingFileURLsOnlyKey:@YES}];
            if (urls.count && urls.count<=64) {
                NSMutableArray *list=[NSMutableArray array];
                for (NSURL *url in urls) {
                    if (!url.fileURL || !url.path.isAbsolutePath ||
                        (url.host.length && ![url.host isEqualToString:@"localhost"])) return NULL;
                    [list addObject:url.path];
                }
                *kind=1;
                data=[NSJSONSerialization dataWithJSONObject:list options:0 error:NULL];
            } else {
                data=[board dataForType:NSPasteboardTypePNG];
                if (!data) data=pngFromTiff([board dataForType:NSPasteboardTypeTIFF]);
                if (data) *kind=2;
            }
        }
        if (!data) data=[[board stringForType:NSPasteboardTypeString] dataUsingEncoding:NSUTF8StringEncoding];
        if (!data.length || data.length > (32 << 20) || generation != board.changeCount) return NULL;
        *len=data.length;
        void *out=malloc(*len);
        if (out) memcpy(out,data.bytes,*len);
        return out;
    }
}

bool ch_copy(const uint8_t *bytes,size_t length) {
    @autoreleasepool {
        NSString *text=[[NSString alloc] initWithBytes:bytes length:length encoding:NSUTF8StringEncoding];
        if (!text) return false;
        NSPasteboard *board=NSPasteboard.generalPasteboard;
        [board clearContents];
        return [board setString:text forType:NSPasteboardTypeString];
    }
}
