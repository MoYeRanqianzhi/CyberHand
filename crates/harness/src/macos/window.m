// The winit view must remain the window's content view and first responder.
// Put a click-through native material and a transparent Metal plane *inside*
// that view. Replacing it breaks IME, file drops and winit's view identity.
#import <AppKit/AppKit.h>
#import <QuartzCore/CAMetalLayer.h>

typedef struct { int32_t left, top, right, bottom; } CHBand;
typedef struct { float x, y, width, height, radius; } CHLens;

@interface CHSurface : NSView
@property(nonatomic,strong) NSView *plane;
@property(nonatomic,strong) NSMutableArray<NSView *> *materials;
@property(nonatomic,strong) NSData *bands;
@property(nonatomic,strong) id local;
@property(nonatomic,strong) id global;
@property(nonatomic) BOOL passive;
@end

@implementation CHSurface
- (NSView *)hitTest:(NSPoint)point { (void)point; return nil; }
- (BOOL)isFlipped { return YES; }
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
    // first click. Only motion is observed, never keyboard contents.
    __weak CHSurface *weak = self;
    NSEventMask mask = NSEventMaskMouseMoved | NSEventMaskLeftMouseUp | NSEventMaskRightMouseUp;
    self.local = [NSEvent addLocalMonitorForEventsMatchingMask:mask handler:^NSEvent *(NSEvent *event) {
        [weak refresh]; return event;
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
- (void)changed:(NSNotification *)note { [self refresh]; }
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
        if (!host.passive) [host observe];
        return (__bridge void *)layer;
    }
}

static NSView *material(NSRect frame, CGFloat corner, bool clear) {
#if __MAC_OS_X_VERSION_MAX_ALLOWED >= 260000
    if (@available(macOS 26.0, *)) {
        NSGlassEffectView *glass = [[NSGlassEffectView alloc] initWithFrame:frame];
        glass.cornerRadius = corner;
        glass.style = clear ? NSGlassEffectViewStyleClear : NSGlassEffectViewStyleRegular;
        return glass;
    }
#endif
    // Sonoma and Sequoia still have behind-window vibrancy. Use a real
    // composited blur, not a captured desktop that can go stale or prompt.
    NSVisualEffectView *effect = [[NSVisualEffectView alloc] initWithFrame:frame];
    effect.blendingMode = NSVisualEffectBlendingModeBehindWindow;
    effect.material = clear ? NSVisualEffectMaterialMenu : NSVisualEffectMaterialPopover;
    effect.state = NSVisualEffectStateActive;
    effect.wantsLayer = YES;
    effect.layer.masksToBounds = YES;
    effect.layer.cornerRadius = corner;
    return effect;
}

bool ch_material_region(void *ptr, const CHBand *bands, size_t count,
                         const CHLens *lenses, size_t n, bool clear) {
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
                NSView *lens = material(frame,rect.radius,clear);
                [host addSubview:lens positioned:NSWindowBelow relativeTo:host.plane];
                [host.materials addObject:lens];
            } else {
                NSView *lens = host.materials[i];
                lens.frame = frame;
#if __MAC_OS_X_VERSION_MAX_ALLOWED >= 260000
                if (@available(macOS 26.0,*)) {
                    if ([lens isKindOfClass:NSGlassEffectView.class])
                        ((NSGlassEffectView *)lens).cornerRadius = rect.radius;
                } else
#endif
                { lens.layer.cornerRadius = rect.radius; }
            }
        }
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
        [surface(window.contentView) refresh];
    }
}
