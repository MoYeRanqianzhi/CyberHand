// A window-local ScreenCaptureKit source for a translucent AppKit host.
// The WindowServer owns the blur behind NSGlassEffectView, including a
// focus-dependent tint. Feed the host a clean, untinted image instead.
// Window state is serialized on AppKit's main queue. ScreenCaptureKit
// delivers pixels on a separate serial queue, one per stream generation.
#import <AppKit/AppKit.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <string.h>
#import <unistd.h>

// WindowServer may report a frame when the *excluded* window repaints.
// Triggering another repaint for identical pixels creates a permanent
// capture -> layout -> draw loop, even on a completely static form. The
// dirty rects describe updates before exclusion, so compare actual rows.
// Keep one immutable surface from the stream's bounded pool, not a copy.
static BOOL sameSurface(CVPixelBufferRef a, CVPixelBufferRef b) {
    if (a == b) return YES;
    if (!a || !b) return NO;
    size_t width = CVPixelBufferGetWidth(a), height = CVPixelBufferGetHeight(a);
    if (width != CVPixelBufferGetWidth(b) || height != CVPixelBufferGetHeight(b)) return NO;
    if (CVPixelBufferLockBaseAddress(a,kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) return NO;
    BOOL same = NO;
    if (CVPixelBufferLockBaseAddress(b,kCVPixelBufferLock_ReadOnly) == kCVReturnSuccess) {
        const uint8_t *left = CVPixelBufferGetBaseAddress(a), *right = CVPixelBufferGetBaseAddress(b);
        size_t ls = CVPixelBufferGetBytesPerRow(a), rs = CVPixelBufferGetBytesPerRow(b);
        same = left && right && width <= ls / 4 && width <= rs / 4;
        for (size_t row = 0; same && row < height; row++) {
            same = !memcmp(left + ls * row, right + rs * row, width * 4);
        }
        CVPixelBufferUnlockBaseAddress(b,kCVPixelBufferLock_ReadOnly);
    }
    CVPixelBufferUnlockBaseAddress(a,kCVPixelBufferLock_ReadOnly);
    return same;
}

@interface CHBackdropOutput : NSObject <SCStreamOutput>
@property(nonatomic,strong) id previous;
@property(nonatomic,copy) void (^deliver)(id);
@end

@implementation CHBackdropOutput
- (void)stream:(SCStream *)stream didOutputSampleBuffer:(CMSampleBufferRef)buffer
        ofType:(SCStreamOutputType)type {
    if (type != SCStreamOutputTypeScreen) return;
    CFArrayRef array = CMSampleBufferGetSampleAttachmentsArray(buffer, false);
    if (!array || !CFArrayGetCount(array)) return;
    NSDictionary *info = (__bridge NSDictionary *)CFArrayGetValueAtIndex(array,0);
    NSInteger status = [info[SCStreamFrameInfoStatus] integerValue];
    if (status == SCFrameStatusIdle) return;
    CVPixelBufferRef image = CMSampleBufferGetImageBuffer(buffer);
    if ((status != SCFrameStatusComplete && status != SCFrameStatusStarted) || !image ||
        CVPixelBufferGetPixelFormatType(image) != kCVPixelFormatType_32BGRA) image = NULL;
    if (sameSurface((__bridge CVPixelBufferRef)self.previous, image)) return;
    self.previous = (__bridge id)image;
    self.deliver(self.previous);
}
@end

@interface CHWindowBackdrop : NSObject <SCStreamDelegate>
@property(nonatomic,weak) NSWindow *window;
@property(nonatomic,strong) SCStream *stream;
@property(nonatomic,strong) CHBackdropOutput *output;
@property(nonatomic,strong) id latest;
@property(nonatomic) CGRect source;
@property(nonatomic) CGDirectDisplayID display;
@property(nonatomic) NSUInteger generation;
@property(nonatomic) NSInteger status;
@end

@implementation CHWindowBackdrop

// Start a fresh generation even if the window moves out and back before
// ScreenCaptureKit returns. Never stretch an old frame to new bounds.
- (void)invalidate {
    self.generation++;
    self.latest = nil;
    self.status = 1;
    SCStream *previous = self.stream;
    self.stream = nil;
    if (previous) {
        [previous removeStreamOutput:self.output type:SCStreamOutputTypeScreen error:NULL];
        self.output = nil;
        [previous stopCaptureWithCompletionHandler:nil];
    }
}

// A blank or stopped stream must not leave a picture of a private desktop
// visible on a different Space. Wake even a static, non-animated panel.
- (void)failed:(NSInteger)code {
    [self invalidate];
    // Nonnegative values are reserved for the polling protocol.
    self.status = code < 0 ? code : -1;
    [self.window.contentView setNeedsDisplay:YES];
}

- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (self.stream == stream) [self failed:error.code];
    });
}

- (void)begin:(SCShareableContent *)content generation:(NSUInteger)generation {
    SCDisplay *screen = nil;
    for (SCDisplay *item in content.displays) {
        if (item.displayID == self.display) { screen = item; break; }
    }
    if (!screen) { [self failed:-4]; return; }

    // Exclude this process, including menus opened after the stream
    // starts. Two overlapping lenses must not sample one another. Some
    // unbundled executables appear only in the window inventory.
    SCContentFilter *filter = nil;
    for (SCRunningApplication *app in content.applications) {
        if (app.processID != getpid()) continue;
        filter = [[SCContentFilter alloc] initWithDisplay:screen excludingApplications:@[app]
                                       exceptingWindows:@[]];
        break;
    }
    if (!filter) {
        NSMutableArray *own = [NSMutableArray new];
        BOOL found = NO;
        for (SCWindow *item in content.windows) {
            if (item.windowID == self.window.windowNumber) found = YES;
            else if (item.owningApplication.processID != getpid()) continue;
            [own addObject:item];
        }
        // An unfiltered fallback would turn a stationary label into a
        // persistent echo in the sampled desktop.
        if (!found) { [self failed:-6]; return; }
        filter = [[SCContentFilter alloc] initWithDisplay:screen excludingWindows:own];
    }
    SCStreamConfiguration *config = [SCStreamConfiguration new];
    config.sourceRect = self.source;
    // Match the physical grid of a small input lens. A settings sheet can
    // cover a whole Retina display, where one sample per point is enough
    // before the host's low-pass filter. No audio or pointer is requested.
    CGFloat scale = self.window.backingScaleFactor;
    CGFloat area = self.source.size.width * self.source.size.height;
    if (area * scale * scale > 1024 * 1024) scale = MIN(1., sqrt(1024 * 1024 / area));
    config.width = MAX(2, lround(self.source.size.width * scale));
    config.height = MAX(2, lround(self.source.size.height * scale));
    config.minimumFrameInterval = CMTimeMake(1, 15);
    config.queueDepth = 3;
    config.pixelFormat = kCVPixelFormatType_32BGRA;
    config.colorSpaceName = kCGColorSpaceSRGB;
    config.showsCursor = NO;
    config.capturesAudio = NO;
    SCStream *stream = [[SCStream alloc] initWithFilter:filter configuration:config delegate:self];
    __weak CHWindowBackdrop *weak = self;
    CHBackdropOutput *output = [CHBackdropOutput new];
    output.deliver = ^(id frame) {
        dispatch_async(dispatch_get_main_queue(), ^{
            CHWindowBackdrop *owner = weak;
            if (!owner || owner.generation != generation) return;
            // Only the most recent image is useful when several arrive
            // before AppKit can present. Nil also invalidates a dark or
            // protected frame instead of preserving the previous Space.
            owner.latest = frame;
            owner.status = frame ? 2 : 1;
            [owner.window.contentView setNeedsDisplay:YES];
        });
    };
    dispatch_queue_t frames = dispatch_queue_create("dev.cyberhand.glass",DISPATCH_QUEUE_SERIAL);
    NSError *error = nil;
    if (![stream addStreamOutput:output type:SCStreamOutputTypeScreen
              sampleHandlerQueue:frames error:&error]) {
        [self failed:error.code];
        return;
    }
    self.stream = stream;
    self.output = output;
    [stream startCaptureWithCompletionHandler:^(NSError *failure) {
        dispatch_async(dispatch_get_main_queue(), ^{
            CHWindowBackdrop *owner = weak;
            if (!owner || owner.generation != generation) {
                // Dismissal can race an asynchronous start. A stop sent
                // before start completed may have had no running target.
                if (!failure) [stream stopCaptureWithCompletionHandler:nil];
            } else if (failure) {
                [owner failed:failure.code];
            }
        });
    }];
}

- (void)refresh {
    NSWindow *window = self.window;
    NSScreen *screen = window.screen;
    BOOL visible = window.visible && !window.miniaturized &&
        (window.occlusionState & NSWindowOcclusionStateVisible);
    CGDirectDisplayID display = visible ? [screen.deviceDescription[@"NSScreenNumber"] unsignedIntValue] : 0;
    NSRect bounds = [window contentRectForFrameRect:window.frame];
    // ScreenCaptureKit takes display-local points with a top-left origin.
    // Cocoa supplies global bottom-left points. Subtract the screen first
    // so mixed backing scales and negative monitor origins stay aligned.
    NSRect source = NSMakeRect(NSMinX(bounds)-NSMinX(screen.frame), NSMaxY(screen.frame)-NSMaxY(bounds),
                               NSWidth(bounds), NSHeight(bounds));
    if (!display || NSIsEmptyRect(bounds) || !NSContainsRect(screen.frame,bounds)) {
        if (self.display) [self invalidate];
        self.display = 0;
        return;
    }
    if (display == self.display && CGRectEqualToRect(source, self.source)) return;
    BOOL moving = self.display != 0;
    [self invalidate];
    self.display = display;
    self.source = source;
    NSUInteger generation = self.generation;
    __weak CHWindowBackdrop *weak = self;
    // Coalesce continuous moves and resizes before enumerating windows.
    // A first show starts on the next turn without adding a drag delay.
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, moving ? 65*NSEC_PER_MSEC : 0),
                   dispatch_get_main_queue(), ^{
        CHWindowBackdrop *owner = weak;
        if (!owner || owner.generation != generation) return;
        [SCShareableContent getShareableContentExcludingDesktopWindows:NO onScreenWindowsOnly:YES
              completionHandler:^(SCShareableContent *content, NSError *error) {
            dispatch_async(dispatch_get_main_queue(), ^{
                CHWindowBackdrop *current = weak;
                if (!current || current.generation != generation) return;
                if (error || !content) [current failed:error.code];
                else [current begin:content generation:generation];
            });
        }];
    });
}

- (void)changed:(NSNotification *)note {
    NSUInteger before = self.generation;
    [self refresh];
    // Invalidate even when the new crop is unavailable (for example
    // while straddling monitors). The old display must disappear now.
    if (before != self.generation && self.window.visible) [self.window.contentView setNeedsDisplay:YES];
}
@end

void *ch_macos_backdrop_open(uint32_t number) {
    @autoreleasepool {
        if (!NSThread.isMainThread || !number) return NULL;
        NSWindow *window = [NSApp windowWithWindowNumber:number];
        if (!window) return NULL;
        CHWindowBackdrop *owner = [CHWindowBackdrop new];
        owner.window = window;
        for (NSNotificationName name in @[NSWindowDidMoveNotification,NSWindowDidResizeNotification,
              NSWindowDidChangeScreenNotification,NSWindowDidChangeBackingPropertiesNotification,
              NSWindowDidChangeOcclusionStateNotification,NSWindowDidMiniaturizeNotification,
              NSWindowDidDeminiaturizeNotification]) {
            [NSNotificationCenter.defaultCenter addObserver:owner selector:@selector(changed:) name:name object:window];
        }
        [owner refresh];
        return (__bridge_retained void *)owner;
    }
}

void ch_macos_backdrop_close(void *handle) {
    @autoreleasepool {
        CHWindowBackdrop *owner = CFBridgingRelease(handle);
        [NSNotificationCenter.defaultCenter removeObserver:owner];
        [owner invalidate];
    }
}

// Each successful read transfers one locked, retained pixel buffer. Its
// owner can consume the stride directly, without an extra packed copy.
int ch_macos_backdrop_take(void *handle, void **lease, const uint8_t **pixels,
                           size_t *stride, size_t *width, size_t *height) {
    @autoreleasepool {
        CHWindowBackdrop *owner = (__bridge CHWindowBackdrop *)handle;
        [owner refresh];
        NSInteger status = owner.status;
        owner.status = 0;
        if (status != 2) return (int)status;
        CVPixelBufferRef frame = (__bridge_retained CVPixelBufferRef)owner.latest;
        owner.latest = nil;
        if (!frame) return -7;
        if (CVPixelBufferLockBaseAddress(frame, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) {
            CVPixelBufferRelease(frame);
            return -7;
        }
        *lease = frame;
        *width = CVPixelBufferGetWidth(frame);
        *height = CVPixelBufferGetHeight(frame);
        *stride = CVPixelBufferGetBytesPerRow(frame);
        *pixels = CVPixelBufferGetBaseAddress(frame);
        return 2;
    }
}

void ch_macos_backdrop_release(void *lease) {
    CVPixelBufferRef frame = lease;
    CVPixelBufferUnlockBaseAddress(frame,kCVPixelBufferLock_ReadOnly);
    CVPixelBufferRelease(frame);
}
