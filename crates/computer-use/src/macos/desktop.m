// System frameworks only. Quartz and Accessibility report top-left points,
// whereas all public CyberHand coordinates are backing pixels. Keep the
// mapping in Rust so screenshots, AX bounds, input and overlays cannot drift.
#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <unistd.h>

typedef struct {
    uint32_t id;
    int32_t primary;
    double x, y, w, h;
    int32_t pixelsWide, pixelsHigh;
} CHDisplay;

static bool displayInfo(CGDirectDisplayID id, CHDisplay *out) {
    if (!CGDisplayIsActive(id) || (CGDisplayIsInMirrorSet(id) && CGDisplayMirrorsDisplay(id))) return false;
    CGRect bounds = CGDisplayBounds(id);
    CGDisplayModeRef mode = CGDisplayCopyDisplayMode(id);
    if (!mode) return false;
    size_t width = CGDisplayModeGetPixelWidth(mode);
    size_t height = CGDisplayModeGetPixelHeight(mode);
    CGDisplayModeRelease(mode);
    // The framebuffer can be rotated relative to the panel's display mode.
    if ((bounds.size.width > bounds.size.height) != (width > height)) {
        size_t swap = width; width = height; height = swap;
    }
    if (CGRectIsEmpty(bounds) || !width || !height || width > INT32_MAX || height > INT32_MAX) return false;
    *out = (CHDisplay){id, id == CGMainDisplayID(), bounds.origin.x, bounds.origin.y,
        bounds.size.width, bounds.size.height, (int32_t)width, (int32_t)height};
    return true;
}

int ch_displays(CHDisplay *out, uint32_t limit) {
    CGDirectDisplayID ids[64];
    uint32_t count = 0;
    if (CGGetActiveDisplayList(64, ids, &count) != kCGErrorSuccess) return -1;
    uint32_t n = 0;
    for (uint32_t i = 0; i < count && n < limit; i++) {
        if (displayInfo(ids[i], out + n)) n++;
    }
    return n;
}

bool ch_display_matches(const CHDisplay *expected) {
    CHDisplay now;
    return displayInfo(expected->id, &now) && now.primary == expected->primary &&
        now.x == expected->x && now.y == expected->y && now.w == expected->w && now.h == expected->h &&
        now.pixelsWide == expected->pixelsWide && now.pixelsHigh == expected->pixelsHigh;
}

// Prefix the internal capture bridge with the platform. The public C ABI
// also exports ch_capture_open and ch_capture_close, with different types.
// Both implementations live in the same Mach-O image for embedding hosts.
//
// The asynchronous framework may complete after a caller times out. Its
// blocks retain only Objective-C objects. No output pointer or stack buffer
// crosses the waiting boundary, even on cancellation or permission denial.
static dispatch_time_t deadline(void) {
    return dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC);
}

// Startup and explicit screenshots need the same TCC identity (which can
// be the terminal for an unpackaged executable). Preflight does not start
// a capture or enumerate other applications. Only the caller presenting
// the initial permission request should set prompt.
bool ch_macos_screen_access(bool prompt) {
    return CGPreflightScreenCaptureAccess() || (prompt && CGRequestScreenCaptureAccess());
}

void *ch_macos_capture_open(uint32_t id, const uint32_t *excluded, size_t count, bool prompt, int *status) {
    @autoreleasepool {
        *status = -1;
        if (!ch_macos_screen_access(prompt)) {
            *status = -2;
            return NULL;
        }
        dispatch_semaphore_t done = dispatch_semaphore_create(0);
        __block SCShareableContent *content = nil;
        __block NSError *failure = nil;
        [SCShareableContent getShareableContentExcludingDesktopWindows:NO onScreenWindowsOnly:YES
            completionHandler:^(SCShareableContent *result, NSError *error) {
                content = result;
                failure = error;
                dispatch_semaphore_signal(done);
            }];
        if (dispatch_semaphore_wait(done, deadline())) { *status = -3; return NULL; }
        if (!content) { if (failure) *status = (int)failure.code; return NULL; }
        for (SCDisplay *display in content.displays) {
            if (display.displayID != id) continue;
            NSMutableArray *omit = [NSMutableArray array];
            if (count) {
                for (SCWindow *window in content.windows) {
                    for (size_t i = 0; i < count; i++) {
                        if (window.windowID == excluded[i]) { [omit addObject:window]; break; }
                    }
                }
            }
            SCContentFilter *filter = [[SCContentFilter alloc] initWithDisplay:display excludingWindows:omit];
            *status = 0;
            return (__bridge_retained void *)filter;
        }
        *status = -4;
        return NULL;
    }
}

void ch_macos_capture_close(void *handle) {
    @autoreleasepool { (void)CFBridgingRelease(handle); }
}

int ch_macos_capture_frame(void *handle, const CHDisplay *display,
                     size_t x, size_t y, size_t width, size_t height, uint8_t *pixels) {
    @autoreleasepool {
        SCContentFilter *filter = (__bridge SCContentFilter *)handle;
        SCStreamConfiguration *config = [SCStreamConfiguration new];
        config.width = display->pixelsWide;
        config.height = display->pixelsHigh;
        config.pixelFormat = kCVPixelFormatType_32BGRA;
        config.colorSpaceName = kCGColorSpaceSRGB;
        config.showsCursor = NO;
        config.capturesAudio = NO;
        // Asking for a fractional sourceRect causes SCK to align to even
        // points on some Retina displays. Slice the native grid instead,
        // including single pixels and odd crop origins without interpolation.
        __block id sample = nil;
        __block NSError *failure = nil;
        dispatch_semaphore_t done = dispatch_semaphore_create(0);
        [SCScreenshotManager captureSampleBufferWithFilter:filter configuration:config
            completionHandler:^(CMSampleBufferRef frame, NSError *error) {
                sample = (__bridge id)frame;
                failure = error;
                dispatch_semaphore_signal(done);
            }];
        if (dispatch_semaphore_wait(done, deadline())) return -3;
        if (!sample) return failure ? (int)failure.code : -5;
        CVPixelBufferRef buffer = CMSampleBufferGetImageBuffer((__bridge CMSampleBufferRef)sample);
        if (!buffer || CVPixelBufferGetPixelFormatType(buffer) != kCVPixelFormatType_32BGRA ||
            CVPixelBufferGetWidth(buffer) != (size_t)display->pixelsWide ||
            CVPixelBufferGetHeight(buffer) != (size_t)display->pixelsHigh ||
            x + width > (size_t)display->pixelsWide || y + height > (size_t)display->pixelsHigh) return -6;
        if (CVPixelBufferLockBaseAddress(buffer, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) return -7;
        size_t stride = CVPixelBufferGetBytesPerRow(buffer);
        uint8_t *base = CVPixelBufferGetBaseAddress(buffer);
        bool valid = base && stride >= (x + width) * 4;
        if (valid) {
            for (size_t row = 0; row < height; row++)
                memcpy(pixels + row * width * 4, base + (y + row) * stride + x * 4, width * 4);
        }
        CVPixelBufferUnlockBaseAddress(buffer, kCVPixelBufferLock_ReadOnly);
        return valid ? 0 : -7;
    }
}

// Keep one tag for all processes in the product. Accessibility keyboards
// and remote input are user input unless the originating event bears it.
static const int64_t kCyberHandTag = 0x4348424B45593130LL;
static const CGMouseButton buttons[] = {kCGMouseButtonLeft, kCGMouseButtonCenter, kCGMouseButtonRight};

bool ch_point(double *x, double *y) {
    CGEventRef event = CGEventCreate(NULL);
    if (!event) return false;
    CGPoint point = CGEventGetLocation(event);
    CFRelease(event);
    *x = point.x; *y = point.y;
    return true;
}

uint8_t ch_input_state(uint8_t *keys) {
    uint8_t held = 0;
    for (int i = 0; i < 5; i++) {
        if (CGEventSourceButtonState(kCGEventSourceStateCombinedSessionState, i < 3 ? buttons[i] : i))
            held |= (uint8_t)(1 << i);
    }
    for (int code = 0; code < 128; code++) {
        // Caps Lock is a latched mode, not an indefinitely held chord.
        if (code != 57 && CGEventSourceKeyState(kCGEventSourceStateCombinedSessionState, code))
            keys[code / 8] |= (uint8_t)(1 << (code % 8));
    }
    return held;
}

static bool post(CGEventRef event, CGEventFlags flags) {
    if (!event) return false;
    CGEventSetIntegerValueField(event, kCGEventSourceUserData, kCyberHandTag);
    CGEventSetFlags(event, flags);
    CGEventPost(kCGHIDEventTap, event);
    CFRelease(event);
    return true;
}

bool ch_post_allowed(void) {
    return CGPreflightPostEventAccess() || CGRequestPostEventAccess();
}

bool ch_mouse(int operation, uint8_t button, int count, double x, double y, uint64_t flags) {
    const CGEventType down[] = {kCGEventLeftMouseDown, kCGEventOtherMouseDown, kCGEventRightMouseDown};
    const CGEventType up[] = {kCGEventLeftMouseUp, kCGEventOtherMouseUp, kCGEventRightMouseUp};
    const CGEventType drag[] = {kCGEventLeftMouseDragged, kCGEventOtherMouseDragged, kCGEventRightMouseDragged};
    if (button >= 3) return false;
    CGEventType type = operation == 1 ? down[button] : operation == 2 ? up[button] :
                       operation == 3 ? drag[button] : kCGEventMouseMoved;
    CGEventRef event = CGEventCreateMouseEvent(NULL, type, CGPointMake(x, y), buttons[button]);
    if (!event) return false;
    if (operation == 1 || operation == 2)
        CGEventSetIntegerValueField(event, kCGMouseEventClickState, count);
    return post(event, flags);
}

bool ch_scroll(bool horizontal, int32_t amount, uint64_t flags) {
    CGEventRef event = CGEventCreateScrollWheelEvent(NULL, kCGScrollEventUnitLine, 2,
        horizontal ? 0 : -amount, horizontal ? -amount : 0);
    return post(event, flags);
}

bool ch_key(uint8_t code, bool pressed, uint64_t flags, const uint16_t *text, size_t length) {
    CGEventRef event = CGEventCreateKeyboardEvent(NULL, code, pressed);
    if (!event) return false;
    if (length) CGEventKeyboardSetUnicodeString(event, length, text);
    return post(event, flags);
}

// Quartz gives us window ownership without activating a background app.
// Mouse drags may cross windows, so revalidate the original window ID/PID
// rather than repeatedly checking the window under the current point.
uint64_t ch_window_at(double x, double y, int32_t owner) {
    @autoreleasepool {
        NSArray *windows = CFBridgingRelease(CGWindowListCopyWindowInfo(
            kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, kCGNullWindowID));
        for (NSDictionary *window in windows) {
            int pid = [window[(__bridge id)kCGWindowOwnerPID] intValue];
            if (owner && pid != owner) continue;
            if ([window[(__bridge id)kCGWindowLayer] intValue] != 0) continue;
            CGRect rect;
            if (!CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)window[(__bridge id)kCGWindowBounds], &rect)) continue;
            if (owner || CGRectContainsPoint(rect, CGPointMake(x,y))) {
                return ((uint64_t)(uint32_t)pid << 32) | [window[(__bridge id)kCGWindowNumber] unsignedIntValue];
            }
        }
        return 0; // Desktop background has no application-owned drag surface.
    }
}

bool ch_window_live(uint64_t identity) {
    @autoreleasepool {
        if (!identity) return true;
        NSArray *rows = CFBridgingRelease(CGWindowListCopyWindowInfo(kCGWindowListOptionIncludingWindow, (CGWindowID)identity));
        for (NSDictionary *row in rows)
            if ([row[(__bridge id)kCGWindowOwnerPID] unsignedIntValue] == (identity >> 32)) return true;
        return false;
    }
}

uint64_t ch_front_window(void) {
    @autoreleasepool {
        pid_t pid = NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier;
        if (!pid) return 0;
        uint64_t window = ch_window_at(0, 0, pid);
        return window ?: ((uint64_t)(uint32_t)pid << 32);
    }
}

// A monitor can outlive a single action but never its owning future. Keep
// delivery on a dedicated CFRunLoop, independent of a busy async runtime.
// In particular, a slow screenshot must not delay the physical stop gesture.
typedef void (*CHKeyCallback)(void *, uint8_t, bool, uint32_t, bool);
@interface CHKeyWatch : NSObject {
@public
    CFMachPortRef tap;
    CFRunLoopRef loop;
    dispatch_semaphore_t started;
    dispatch_semaphore_t retired;
    CHKeyCallback callback;
    void *context;
}
@end
@implementation CHKeyWatch
@end

static CGEventRef observeKey(CGEventTapProxy proxy, CGEventType type, CGEventRef event, void *context) {
    (void)proxy;
    CHKeyWatch *watch = (__bridge CHKeyWatch *)context;
    if (type == kCGEventTapDisabledByTimeout || type == kCGEventTapDisabledByUserInput) {
        CGEventTapEnable(watch->tap, true);
        return event;
    }
    uint16_t code = CGEventGetIntegerValueField(event, kCGKeyboardEventKeycode);
    if (code > 127 || CGEventGetIntegerValueField(event, kCGKeyboardEventAutorepeat)) return event;
    bool down = type == kCGEventFlagsChanged ?
        CGEventSourceKeyState(kCGEventSourceStateCombinedSessionState, code) : type == kCGEventKeyDown;
    bool own = CGEventGetIntegerValueField(event, kCGEventSourceUserData) == kCyberHandTag;
    watch->callback(watch->context, (uint8_t)code, down, (uint32_t)(CGEventGetTimestamp(event) / 1000000), own);
    return event; // listen-only taps never consume a user's keys.
}

void *ch_watch_keys(void *context, CHKeyCallback callback) {
    @autoreleasepool {
        CHKeyWatch *watch = [CHKeyWatch new];
        watch->context = context;
        watch->callback = callback;
        CGEventMask mask = CGEventMaskBit(kCGEventKeyDown) | CGEventMaskBit(kCGEventKeyUp) |
                           CGEventMaskBit(kCGEventFlagsChanged);
        watch->tap = CGEventTapCreate(kCGSessionEventTap, kCGHeadInsertEventTap,
            kCGEventTapOptionListenOnly, mask, observeKey, (__bridge void *)watch);
        if (!watch->tap) {
            if (!CGPreflightListenEventAccess()) CGRequestListenEventAccess();
            return NULL;
        }
        watch->started = dispatch_semaphore_create(0);
        watch->retired = dispatch_semaphore_create(0);
        [NSThread detachNewThreadWithBlock:^{
            @autoreleasepool {
                watch->loop = (CFRunLoopRef)CFRetain(CFRunLoopGetCurrent());
                CFRunLoopSourceRef source = CFMachPortCreateRunLoopSource(NULL, watch->tap, 0);
                CFRunLoopAddSource(watch->loop, source, kCFRunLoopDefaultMode);
                CGEventTapEnable(watch->tap, true);
                // Signal from INSIDE the run loop. Otherwise cancellation
                // could stop it between the signal and CFRunLoopRun().
                CFRunLoopPerformBlock(watch->loop, kCFRunLoopDefaultMode, ^{
                    dispatch_semaphore_signal(watch->started);
                });
                CFRunLoopRun();
                CFRunLoopRemoveSource(watch->loop, source, kCFRunLoopDefaultMode);
                CFMachPortInvalidate(watch->tap);
                CFRelease(source);
                dispatch_semaphore_signal(watch->retired);
            }
        }];
        dispatch_semaphore_wait(watch->started, DISPATCH_TIME_FOREVER);
        return (__bridge_retained void *)watch;
    }
}

void ch_unwatch_keys(void *handle) {
    @autoreleasepool {
        CHKeyWatch *watch = CFBridgingRelease(handle);
        CFRunLoopStop(watch->loop);
        // After this barrier Rust may free the context. No callbacks are
        // queued to the GUI thread, so the teardown cannot wait on it.
        dispatch_semaphore_wait(watch->retired, DISPATCH_TIME_FOREVER);
        CFRelease(watch->tap);
        CFRelease(watch->loop);
    }
}

void ch_held_keys(uint8_t *keys) {
    for (int code = 0; code < 128; code++) {
        if (code != 57 && CGEventSourceKeyState(kCGEventSourceStateHIDSystemState, code))
            keys[code / 8] |= (uint8_t)(1 << (code % 8));
    }
}
