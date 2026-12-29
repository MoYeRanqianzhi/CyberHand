// The winit view must remain the window's content view and first responder.
// Put a click-through native material and a transparent Metal plane *inside*
// that view. Replacing it breaks IME, file drops and winit's view identity.
#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>
#import <CoreImage/CoreImage.h>

typedef struct { int32_t left, top, right, bottom; } CHBand;
typedef struct { float x, y, width, height, radius; } CHLens;

@interface CHSurface : NSView
@property(nonatomic,strong) NSView *plane;
@property(nonatomic,strong) NSView *ink;
@property(nonatomic,strong) CAMetalLayer *coverage;
@property(nonatomic,strong) NSMutableArray<NSView *> *materials;
@property(nonatomic,strong) NSData *bands;
@property(nonatomic,strong) id local;
@property(nonatomic,strong) id global;
@property(nonatomic) BOOL passive;
@property(nonatomic) BOOL frosted;
@end

@implementation CHSurface
// The glass never participates in responder selection. The hosting
// view still owns selection, keyboard focus, IME and file drops.
- (NSView *)hitTest:(NSPoint)point { (void)point; return nil; }
- (BOOL)mouseDownCanMoveWindow { return NO; }
- (BOOL)isFlipped { return YES; }
- (void)layout {
    [super layout];
    // A mask is not a subview. Its model layer needs the same logical
    // extent as the glass when a sheet resizes or the bar changes mode.
    if (self.coverage) {
        [CATransaction begin];
        [CATransaction setDisableActions:YES];
        self.coverage.frame = self.ink.bounds;
        self.coverage.contentsScale = self.window.backingScaleFactor;
        [CATransaction commit];
    }
}
- (void)refresh {
    NSWindow *window = self.window;
    if (!self.bands || !window || self.passive || !window.visible) return;
    // Changing ignoresMouseEvents after mouseDown would strand an active
    // drag. Leave it alone while the owner is tracking a selection.
    if (NSEvent.pressedMouseButtons) return;
    NSPoint p = [self convertPoint:window.mouseLocationOutsideOfEventStream fromView:nil];
    CGFloat scale = window.backingScaleFactor;
    int x = (int)floor(p.x*scale), y = (int)floor(p.y*scale);
    const CHBand *bands = self.bands.bytes;
    size_t count = self.bands.length / sizeof(CHBand);
    bool hit = false;
    if (NSPointInRect(p,self.bounds)) {
        for (size_t i=0; i<count && bands[i].top<=y; i++) {
            if (bands[i].bottom>y && bands[i].left<=x && x<bands[i].right) {hit=true;break;}
        }
    }
    if (window.ignoresMouseEvents == hit) window.ignoresMouseEvents = !hit;
}
- (void)observe {
    // AppKit has no public per-window input shape API. Reuse the exact
    // physical bands that drive the other backends, and switch before the
    // first click. No key events or global mouse presses are observed.
    __weak CHSurface *weak = self;
    NSEventMask mask = NSEventMaskMouseMoved | NSEventMaskLeftMouseUp | NSEventMaskRightMouseUp;
    self.local = [NSEvent addLocalMonitorForEventsMatchingMask:mask handler:^NSEvent *(NSEvent *event) {
        if (event.type == NSEventTypeMouseMoved) [weak refresh];
        else {
            // Do not change click-through until the owning view has
            // received the release, especially at a rounded boundary.
            dispatch_async(dispatch_get_main_queue(), ^{ [weak refresh]; });
            // On Tahoe the transparent glass subtree can swallow the
            // release even though mouseDown reaches winit. Deliver the
            // original local release to its own content view exactly
            // once. winit derives both cursor position and button state
            // from this event, so dragging out still cancels the click.
            NSView *content = weak.superview;
            if (event.type == NSEventTypeLeftMouseUp && content &&
                event.window && event.window == content.window) {
                [content mouseUp:event];
                return nil;
            }
        }
        return event;
    }];
    self.global = [NSEvent addGlobalMonitorForEventsMatchingMask:mask handler:^(NSEvent *event) {
        (void)event;
        [weak refresh];
    }];
    for (NSNotificationName name in @[NSWindowDidMoveNotification,NSWindowDidResizeNotification,
                                       NSWindowDidChangeOcclusionStateNotification]) {
        [NSNotificationCenter.defaultCenter addObserver:self selector:@selector(changed:) name:name object:self.window];
    }
}
- (void)changed:(NSNotification *)note {
    [self refresh];
    if ([note.name isEqualToString:NSWindowDidChangeOcclusionStateNotification] &&
        (self.window.occlusionState & NSWindowOcclusionStateVisible)) {
        [self.superview setNeedsDisplay:YES];
    }
}
- (void)dealloc {
    if (_local) [NSEvent removeMonitor:_local];
    if (_global) [NSEvent removeMonitor:_global];
    [NSNotificationCenter.defaultCenter removeObserver:self];
}
@end

static CHSurface *surface(NSView *view) {
    for (NSView *child in view.subviews)
        if ([child isKindOfClass:CHSurface.class]) return (CHSurface *)child;
    return nil;
}

void *ch_material_attach(void *ptr, bool snip) {
    @autoreleasepool {
        NSView *view = (__bridge NSView *)ptr;
        NSWindow *window = view.window;
        if (!window || !NSThread.isMainThread) return NULL;
        CHSurface *current = surface(view);
        if (current) return (__bridge void *)current.plane.layer;
        window.opaque = NO;
        window.backgroundColor = NSColor.clearColor;
        window.hasShadow = NO;
        window.animationBehavior = NSWindowAnimationBehaviorNone;
        window.collectionBehavior |= NSWindowCollectionBehaviorFullScreenAuxiliary;
        // A press on an undecorated transparent window may otherwise
        // enter AppKit's background drag loop and swallow mouseUp. Only
        // the editor grip and unused caption request a native drag.
        window.movableByWindowBackground = NO;
        window.acceptsMouseMovedEvents = YES;
        CHSurface *host = [[CHSurface alloc] initWithFrame:view.bounds];
        host.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
        host.materials = [NSMutableArray new];
        host.passive = window.ignoresMouseEvents || snip;
        [view addSubview:host];
        NSView *plane = [[NSView alloc] initWithFrame:host.bounds];
        plane.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
        CAMetalLayer *layer = [CAMetalLayer layer];
        layer.opaque = NO;
        layer.contentsScale = window.backingScaleFactor;
        plane.layer = layer;
        plane.wantsLayer = YES;
        host.plane = plane;
        [host addSubview:plane];
        if (!window.ignoresMouseEvents) [host observe];
        return (__bridge void *)layer;
    }
}

// Resolve the class through AppKit on the running OS. A Sonoma binary
// must load before the Tahoe class exists, even when linked with full LTO
// and no separate compiler runtime in the standalone executable. Keep this
// small list of public setters local to the native material adapter.
@protocol CHGlassView <NSObject>
- (void)setStyle:(NSInteger)style;
- (void)setCornerRadius:(CGFloat)corner;
@end

static NSView *clearGlass(NSRect frame, CGFloat corner) {
    // Honor the user's system preference on the next window creation.
    // Standard vibrancy lets AppKit choose an accessible opaque material.
    if (NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceTransparency) return nil;
    Class glassClass = NSClassFromString(@"NSGlassEffectView");
    if (!glassClass || ![glassClass instancesRespondToSelector:@selector(setStyle:)] ||
        ![glassClass instancesRespondToSelector:@selector(setCornerRadius:)]) return nil;
    NSView<CHGlassView> *glass = [[glassClass alloc] initWithFrame:frame];
    [glass setCornerRadius:corner];
    // Public NSGlassEffectViewStyleClear raw value. Older SDKs lack
    // this declaration even when the resulting build runs on Tahoe.
    [glass setStyle:1];
    glass.wantsLayer = YES;
    return glass;
}

static CIFilter *soften(CGFloat radius) {
    CIFilter *blur = [CIFilter filterWithName:@"CIGaussianBlur"];
    [blur setValue:@(radius) forKey:kCIInputRadiusKey];
    return blur;
}

// On compact windows Tahoe can lift a dark background toward gray even
// in Clear style. Restore a little local contrast without imposing a
// light or dark appearance. Large sheets already preserve the full range.
static NSArray<CIFilter *> *optics(CGFloat radius, bool compact) {
    CIFilter *blur = soften(radius);
    if (!blur) return @[];
    if (!compact) return @[blur];
    CIFilter *contrast = [CIFilter filterWithName:@"CIColorControls"];
    if (!contrast) return @[blur];
    [contrast setValue:@1.09 forKey:@"inputContrast"];
    [contrast setValue:@1.07 forKey:@"inputSaturation"];
    [contrast setValue:@(-0.016) forKey:@"inputBrightness"];
    return @[blur, contrast];
}

// Keep text sharp on both halves of a light/dark split without asking
// for Screen Recording. A second glass view sees the same live desktop.
// Filter that *view*, then clip it to the antialiased Metal glyphs. A
// backgroundFilter on the mask layer would invert the entire window.
void *ch_material_ink(void *ptr, bool editor, bool sheet) {
    @autoreleasepool {
        CHSurface *host = surface((__bridge NSView *)ptr);
        if (!host || !NSThread.isMainThread) return NULL;
        if (host.coverage) return (__bridge void *)host.coverage;
        NSView *ink = clearGlass(host.bounds, 0);
        CIFilter *tone = [CIFilter filterWithName:@"CIColorMatrix"];
        if (!ink || !tone) return NULL;
        NSArray *source = optics(editor ? 4.0 : 6.0, !sheet);
        // Match the DirectComposition crossover. A stroke can intentionally
        // switch color midway over two adjacent windows. Blur only the
        // source light, never the glyph coverage or the foreground icons.
        const CGFloat gain = 255.0, bias = 0.5 + gain * 0.47;
        CIVector *gray = [CIVector vectorWithX:-0.2126*gain Y:-0.7152*gain Z:-0.0722*gain W:0];
        [tone setValue:gray forKey:@"inputRVector"];
        [tone setValue:gray forKey:@"inputGVector"];
        [tone setValue:gray forKey:@"inputBVector"];
        [tone setValue:[CIVector vectorWithX:bias Y:bias Z:bias W:0] forKey:@"inputBiasVector"];
        CAMetalLayer *coverage = [CAMetalLayer layer];
        coverage.opaque = NO;
        coverage.contentsScale = host.window.backingScaleFactor;
        coverage.frame = ink.bounds;
        ink.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
        [host addSubview:ink positioned:NSWindowAbove relativeTo:host.plane];
        ink.layer.filters = [source arrayByAddingObject:tone];
        ink.layer.mask = coverage;
        host.ink = ink;
        host.coverage = coverage;
        return (__bridge void *)coverage;
    }
}

// Blur the live material before the Metal plane, never the title,
// photos or text. The view's shape and first responder stay intact
// when a resident window changes its finish.
static void applyOptics(NSView *glass, bool editor, bool sheet, bool frosted) {
    glass.alphaValue = frosted ? 1.0 : (editor ? 0.79 : (sheet ? 1.0 : 0.91));
    CGFloat radius = frosted ? (editor ? 8.0 : 14.0) : (editor ? 2.3 : 4.5);
    glass.layer.filters = optics(radius, !sheet);
}

static NSView *material(NSRect frame, CGFloat corner, bool editor, bool sheet, bool frosted) {
    NSView *glass = clearGlass(frame, corner);
    if (glass) {
        // Clear glass transmits the desktop colors, but on an active
        // window it can also transmit every line of a terminal. Give
        // dense popups a little more blur than the compact input bar.
        // The outer clip contains the filter's expanding sample footprint.
        NSView *clip = [[NSView alloc] initWithFrame:frame];
        clip.wantsLayer = YES;
        clip.layer.cornerRadius = corner;
        clip.layer.masksToBounds = YES;
        glass.frame = clip.bounds;
        glass.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
        [clip addSubview:glass];
        // Only attenuate the material. Changing window.alphaValue would
        // also wash out text and icons. Allow a little direct light in the
        // editor, keeping dense menus closer to the defocused glass.
        applyOptics(glass, editor, sheet, frosted);
        return clip;
    }
    // Sonoma and Sequoia still have behind-window vibrancy. Use a real
    // composited blur, not a captured desktop that can go stale or prompt.
    NSVisualEffectView *effect = [[NSVisualEffectView alloc] initWithFrame:frame];
    effect.blendingMode = NSVisualEffectBlendingModeBehindWindow;
    effect.material = editor ? NSVisualEffectMaterialHUDWindow : NSVisualEffectMaterialPopover;
    effect.state = NSVisualEffectStateActive;
    effect.wantsLayer = YES;
    effect.layer.masksToBounds = YES;
    effect.layer.cornerRadius = corner;
    return effect;
}

bool ch_material_region(void *ptr, const CHBand *bands, size_t count,
                         const CHLens *lenses, size_t n, bool editor, bool sheet, bool frosted) {
    @autoreleasepool {
        CHSurface *host = surface((__bridge NSView *)ptr);
        if (!host || n>4) return false;
        host.bands = [NSData dataWithBytes:bands length:sizeof(CHBand)*count];
        while (host.materials.count>n) {
            [host.materials.lastObject removeFromSuperview];
            [host.materials removeLastObject];
        }
        // The history controls are separate lenses. A single bounding box
        // would blur the gaps that intentionally remain click-through.
        for (size_t i=0;i<n;i++) {
            CHLens rect = lenses[i];
            NSRect frame = NSMakeRect(rect.x,rect.y,rect.width,rect.height);
            if (i>=host.materials.count) {
                NSView *lens = material(frame,rect.radius,editor,sheet,frosted);
                [host addSubview:lens positioned:NSWindowBelow relativeTo:host.plane];
                [host.materials addObject:lens];
            } else {
                NSView *lens = host.materials[i];
                lens.frame = frame;
                lens.layer.cornerRadius = rect.radius;
                if (![lens isKindOfClass:NSVisualEffectView.class]) {
                    [(id<CHGlassView>)lens.subviews.firstObject setCornerRadius:rect.radius];
                    if (host.frosted != frosted) {
                        applyOptics(lens.subviews.firstObject, editor, sheet, frosted);
                    }
                }
            }
        }
        host.frosted = frosted;
        [host refresh];
        return true;
    }
}

bool ch_dark_material(void) {
    @autoreleasepool {
        NSAppearanceName name = [NSApp.effectiveAppearance bestMatchFromAppearancesWithNames:
            @[NSAppearanceNameAqua, NSAppearanceNameDarkAqua]];
        return [name isEqualToString:NSAppearanceNameDarkAqua];
    }
}

void ch_activate(void *ptr) {
    @autoreleasepool {
        NSWindow *window = ((__bridge NSView *)ptr).window;
        [NSApp activate];
        [window makeKeyAndOrderFront:nil];
        [window makeFirstResponder:window.contentView];
    }
}

int32_t ch_previous(int64_t *start, uint32_t *window) {
    @autoreleasepool {
        NSRunningApplication *app = NSWorkspace.sharedWorkspace.frontmostApplication;
        if (!app || app.processIdentifier == getpid() || !app.launchDate) return 0;
        *start = (int64_t)(app.launchDate.timeIntervalSince1970*1000000);
        NSArray *windows = CFBridgingRelease(CGWindowListCopyWindowInfo(
            kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,kCGNullWindowID));
        for (NSDictionary *row in windows) {
            if ([row[(__bridge id)kCGWindowOwnerPID] intValue]==app.processIdentifier &&
                ![row[(__bridge id)kCGWindowLayer] intValue]) {
                *window = [row[(__bridge id)kCGWindowNumber] unsignedIntValue];
                return app.processIdentifier;
            }
        }
        return 0;
    }
}

void ch_restore(void *ptr, int32_t pid, int64_t start) {
    @autoreleasepool {
        NSWindow *window = ((__bridge NSView *)ptr).window;
        NSRunningApplication *previous = [NSRunningApplication runningApplicationWithProcessIdentifier:pid];
        // Never steal focus back if a user has switched elsewhere, or if
        // the former application has exited and its PID has been reused.
        if (window.keyWindow && NSApp.active && previous && !previous.terminated &&
            (int64_t)(previous.launchDate.timeIntervalSince1970*1000000)==start) {
            [NSApp yieldActivationToApplication:previous];
            [previous activateWithOptions:0];
        }
    }
}

bool ch_visible_area(uint32_t display, int32_t *insets) {
    @autoreleasepool {
        for (NSScreen *s in NSScreen.screens) {
            if ([s.deviceDescription[@"NSScreenNumber"] unsignedIntValue]!=display) continue;
            // Return physical insets, not a global Cocoa rectangle. Winit
            // owns the origin on mixed-DPI monitor configurations.
            NSRect frame=s.frame, work=s.visibleFrame;
            double scale=s.backingScaleFactor;
            insets[0]=lround((NSMinX(work)-NSMinX(frame))*scale);
            insets[1]=lround((NSMaxY(frame)-NSMaxY(work))*scale);
            insets[2]=lround((NSMaxX(frame)-NSMaxX(work))*scale);
            insets[3]=lround((NSMinY(work)-NSMinY(frame))*scale);
            return true;
        }
        return false;
    }
}

void ch_order(void *ptr) {
    @autoreleasepool {
        // Winit maps set_visible(true) to makeKeyAndOrderFront. A command
        // list is recreated after every edit. It may move in front of the
        // editor, but never replace its text responder or cancel the IME.
        NSWindow *window = ((__bridge NSView *)ptr).window;
        [window orderFrontRegardless];
        [window.contentView layoutSubtreeIfNeeded];
        [surface(window.contentView) refresh];
        // Ordering a new popup can replace its pre-map Metal drawable.
        // The first winit redraw may run inside that same transaction.
        // Invalidate the owning view after the transaction commits so a
        // static menu never waits for the next pointer or arrow key.
        __weak NSView *content = window.contentView;
        dispatch_async(dispatch_get_main_queue(), ^{
            if (content.window.visible) [content setNeedsDisplay:YES];
        });
    }
}
