// AppKit windows belong to the process main thread. The CLI keeps a minimal
// Core Foundation loop there and does not initialize NSApplication unless a
// window is actually shown. Existing Cocoa hosts use their own loop.
#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>
#import <stdatomic.h>

static void keepAlive(void *context) { (void)context; }

bool ch_is_main(void) { return NSThread.isMainThread; }

void ch_ui_loop(void) {
    @autoreleasepool {
        CFRunLoopSourceContext sourceContext = {0};
        sourceContext.perform = keepAlive;
        CFRunLoopSourceRef source = CFRunLoopSourceCreate(NULL, 0, &sourceContext);
        CFRunLoopAddSource(CFRunLoopGetMain(), source, kCFRunLoopDefaultMode);
        CFRunLoopRun();
        CFRunLoopRemoveSource(CFRunLoopGetMain(), source, kCFRunLoopDefaultMode);
        CFRelease(source);
    }
}

void ch_ui_done(void) {
    // Queue even if the CLI completed before its parent entered CFRunLoopRun.
    CFRunLoopPerformBlock(CFRunLoopGetMain(), kCFRunLoopCommonModes, ^{
        CFRunLoopStop(CFRunLoopGetMain());
    });
    CFRunLoopWakeUp(CFRunLoopGetMain());
}

static bool onMain(void (^operation)(void)) {
    if (NSThread.isMainThread) { operation(); return true; }
    // A host without a running main loop must get an actionable error,
    // never a deadlocked worker. Cancel only a block that has not started.
    // The lock makes the timeout safe even for a borrowed Pixmap pointer.
    NSCondition *gate = [NSCondition new];
    __block bool cancelled = false, finished = false;
    [gate lock];
    CFRunLoopPerformBlock(CFRunLoopGetMain(), kCFRunLoopCommonModes, ^{
        @autoreleasepool {
            [gate lock];
            if (!cancelled) operation();
            finished = true;
            [gate signal];
            [gate unlock];
        }
    });
    CFRunLoopWakeUp(CFRunLoopGetMain());
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:3];
    while (!finished && [gate waitUntilDate:deadline]) {}
    bool ok = finished;
    cancelled = !ok;
    [gate unlock];
    return ok;
}

// Signals coalesce, including motion while a window is already painting.
// A pending command remains readable across the transition into a wait.
@interface CHWake : NSObject {
@public
    dispatch_semaphore_t semaphore;
    atomic_bool pending;
}
@end
@implementation CHWake
@end

static void notify(CHWake *wake) {
    if (wake && !atomic_exchange(&wake->pending, true))
        dispatch_semaphore_signal(wake->semaphore);
}

void *ch_wake_new(void) {
    CHWake *wake = [CHWake new];
    wake->semaphore = dispatch_semaphore_create(0);
    atomic_init(&wake->pending, false);
    return (__bridge_retained void *)wake;
}
void ch_wake_signal(void *ptr) { notify((__bridge CHWake *)ptr); }
void ch_wake_close(void *ptr) { (void)CFBridgingRelease(ptr); }
void ch_wake_wait(void *ptr, int64_t ns) {
    CHWake *wake = (__bridge CHWake *)ptr;
    dispatch_time_t end = ns < 0 ? DISPATCH_TIME_FOREVER : dispatch_time(DISPATCH_TIME_NOW, ns);
    if (!dispatch_semaphore_wait(wake->semaphore, end)) atomic_store(&wake->pending, false);
}

@interface CHOverlay : NSPanel
@property(nonatomic) BOOL hiddenPointer;
@property(nonatomic) CFMachPortRef motion;
@property(nonatomic) CFRunLoopSourceRef source;
@property(nonatomic, strong) CHWake *wake;
@end
@implementation CHOverlay
- (BOOL)canBecomeKeyWindow { return NO; }
- (BOOL)canBecomeMainWindow { return NO; }
@end

static CGEventRef moved(CGEventTapProxy proxy, CGEventType type, CGEventRef event, void *context) {
    (void)proxy;
    CHOverlay *panel = (__bridge CHOverlay *)context;
    if (type == kCGEventTapDisabledByTimeout || type == kCGEventTapDisabledByUserInput)
        CGEventTapEnable(panel.motion, true);
    notify(panel.wake);
    return event;
}

static void untrack(CHOverlay *panel) {
    if (panel.source) {
        CFRunLoopRemoveSource(CFRunLoopGetMain(), panel.source, kCFRunLoopCommonModes);
        CFMachPortInvalidate(panel.motion);
        CFRelease(panel.source);
        CFRelease(panel.motion);
        panel.motion = NULL;
        panel.source = NULL;
    }
    panel.wake = nil;
}

bool ch_panel_track(void *ptr, void *wake) {
    @autoreleasepool {
        CHOverlay *panel = (__bridge CHOverlay *)ptr;
        __block bool tracking = false;
        bool ok = onMain(^{
            if (!wake) { untrack(panel); return; }
            panel.wake = (__bridge CHWake *)wake;
            if (!panel.motion) {
                CGEventMask mask = CGEventMaskBit(kCGEventMouseMoved) |
                    CGEventMaskBit(kCGEventLeftMouseDragged) |
                    CGEventMaskBit(kCGEventRightMouseDragged) |
                    CGEventMaskBit(kCGEventOtherMouseDragged);
                panel.motion = CGEventTapCreate(kCGSessionEventTap, kCGTailAppendEventTap,
                    kCGEventTapOptionListenOnly, mask, moved, (__bridge void *)panel);
                if (panel.motion) {
                    panel.source = CFMachPortCreateRunLoopSource(NULL, panel.motion, 0);
                    CFRunLoopAddSource(CFRunLoopGetMain(), panel.source, kCFRunLoopCommonModes);
                    // Close the race with motion just before registration.
                    notify(panel.wake);
                }
            }
            tracking = panel.motion != NULL;
        });
        return ok && (!wake || tracking);
    }
}

void *ch_panel_new(bool annotation) {
    @autoreleasepool {
        __block CHOverlay *panel = nil;
        onMain(^{
            if (!NSApp) {
                [NSApplication sharedApplication];
                [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
            }
            panel = [[CHOverlay alloc] initWithContentRect:NSMakeRect(0,0,1,1)
                styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
                backing:NSBackingStoreBuffered defer:NO];
            panel.releasedWhenClosed = NO;
            panel.backgroundColor = NSColor.clearColor;
            panel.opaque = NO;
            panel.hasShadow = NO;
            panel.hidesOnDeactivate = NO;
            panel.ignoresMouseEvents = YES;
            panel.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces |
                NSWindowCollectionBehaviorFullScreenAuxiliary | NSWindowCollectionBehaviorStationary |
                NSWindowCollectionBehaviorIgnoresCycle;
            panel.animationBehavior = NSWindowAnimationBehaviorNone;
            panel.level = CGWindowLevelForKey(annotation ? kCGStatusWindowLevelKey : kCGCursorWindowLevelKey);
            // Annotations remain ordinary composited content for both user
            // screenshots and agent observations. The transient badge hides
            // explicitly for capture because modern SCK ignores sharingType.
            panel.contentView.wantsLayer = YES;
            panel.contentView.layer.contentsGravity = kCAGravityResize;
        });
        return (__bridge_retained void *)panel;
    }
}

static void restore(CHOverlay *panel) {
    // Never decrement the process hide count for another overlay. In
    // particular, a semantic pointer has no authority over the user's one.
    if (panel.hiddenPointer && CGDisplayShowCursor(kCGDirectMainDisplay) == kCGErrorSuccess)
        panel.hiddenPointer = NO;
}

bool ch_panel_show(void *ptr, bool visible, bool replaceCursor) {
    @autoreleasepool {
        CHOverlay *panel = (__bridge CHOverlay *)ptr;
        return onMain(^{
            if (visible) {
                [panel orderFrontRegardless];
                [panel displayIfNeeded];
                [CATransaction flush];
                // Always present the replacement before hiding the real
                // pointer. If the OS declines, leave its cursor untouched.
                if (replaceCursor && !panel.hiddenPointer && panel.isVisible)
                    panel.hiddenPointer = CGDisplayHideCursor(kCGDirectMainDisplay) == kCGErrorSuccess;
            } else {
                restore(panel);
                [panel orderOut:nil];
                [CATransaction flush];
            }
        });
    }
}

bool ch_panel_update(void *ptr, double x, double y, double scale,
                     const uint8_t *pixels, uint32_t width, uint32_t height) {
    @autoreleasepool {
        CHOverlay *panel = (__bridge CHOverlay *)ptr;
        CGImageRef image = NULL;
        if (pixels) {
            // tiny-skia owns premultiplied RGBA. Take an immutable copy
            // before handing it to Core Animation, whose commits are async.
            NSData *data = [NSData dataWithBytes:pixels length:(size_t)width * height * 4];
            CGDataProviderRef provider = CGDataProviderCreateWithCFData((__bridge CFDataRef)data);
            CGColorSpaceRef colors = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
            image = CGImageCreate(width, height, 8, 32, width * 4, colors,
                kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big, provider, NULL, false, kCGRenderingIntentDefault);
            CGColorSpaceRelease(colors);
            CGDataProviderRelease(provider);
            if (!image) return false;
        }
        bool ok = onMain(^{
            // Only AppKit reverses Y. Quartz input, AX and capture all
            // have a top-left origin and must not apply this conversion.
            double top = CGDisplayBounds(CGMainDisplayID()).size.height;
            [CATransaction begin];
            [CATransaction setDisableActions:YES];
            if (image) {
                [panel setFrame:NSMakeRect(x, top - y - height / scale, width / scale, height / scale) display:NO];
                panel.contentView.layer.contentsScale = scale;
                panel.contentView.layer.contents = (__bridge id)image;
            } else {
                [panel setFrameTopLeftPoint:NSMakePoint(x, top - y)];
            }
            [CATransaction commit];
            [CATransaction flush];
        });
        if (image) CGImageRelease(image);
        return ok;
    }
}

void ch_panel_close(void *ptr) {
    @autoreleasepool {
        CHOverlay *panel = CFBridgingRelease(ptr);
        // Retain the panel through its final main-thread cleanup even when
        // a host is shutting down and the worker cannot wait for a reply.
        void (^close)(void) = ^{
            untrack(panel);
            restore(panel);
            [panel orderOut:nil];
            [panel close];
        };
        if (!onMain(close)) {
            CFRunLoopPerformBlock(CFRunLoopGetMain(), kCFRunLoopCommonModes, close);
            CFRunLoopWakeUp(CFRunLoopGetMain());
        }
    }
}
