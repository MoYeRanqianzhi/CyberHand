// A Carbon hot-key registration is a reservation of one exact combination,
// not a global keyboard monitor. It remains effective while an agent operates
// other applications, without asking to read unrelated user keystrokes.
#import <AppKit/AppKit.h>
#import <Carbon/Carbon.h>

typedef void (*CHTrayCallback)(void *, uint32_t, uint32_t);
static const OSType product = 0x43484252;

@interface CHTray : NSObject
@property(nonatomic,strong) NSStatusItem *item;
@property(nonatomic,strong) NSMutableDictionary<NSNumber *,NSValue *> *keys;
@property(nonatomic,strong) NSMutableSet<NSNumber *> *pressed;
@property(nonatomic) EventHandlerRef handler;
@property(nonatomic) void *context;
@property(nonatomic) CHTrayCallback callback;
@end

@implementation CHTray
- (void)clicked:(id)sender {
    (void)sender;
    NSEvent *event = NSApp.currentEvent;
    bool menu = event.type==NSEventTypeRightMouseUp || (event.modifierFlags & NSEventModifierFlagControl);
    self.callback(self.context, menu ? 1 : 0, 0);
}
@end

static OSStatus hotkey(EventHandlerCallRef next,EventRef event,void *context) {
    (void)next;
    CHTray *tray=(__bridge CHTray *)context;
    EventHotKeyID id;
    if (GetEventParameter(event,kEventParamDirectObject,typeEventHotKeyID,NULL,sizeof(id),NULL,&id)!=noErr ||
        id.signature!=product) return eventNotHandledErr;
    NSNumber *key=@(id.id);
    if (GetEventKind(event)==kEventHotKeyReleased) {
        [tray.pressed removeObject:key];
    } else if (tray.keys[key] && ![tray.pressed containsObject:key]) {
        [tray.pressed addObject:key];
        tray.callback(tray.context,id.id,(uint32_t)(uint64_t)(GetEventTime(event)*1000.));
    }
    return noErr;
}

void *ch_tray_start(void *context, CHTrayCallback callback) {
    @autoreleasepool {
        if (!NSThread.isMainThread) return NULL;
        CHTray *tray=[CHTray new];
        tray.context=context;
        tray.callback=callback;
        tray.keys=[NSMutableDictionary dictionary];
        tray.pressed=[NSMutableSet set];
        EventTypeSpec events[]={{kEventClassKeyboard,kEventHotKeyPressed},{kEventClassKeyboard,kEventHotKeyReleased}};
        EventHandlerRef handler=NULL;
        if (InstallApplicationEventHandler(hotkey,2,events,(__bridge void *)tray,&handler)!=noErr)
            return NULL;
        tray.handler=handler;
        tray.item=[NSStatusBar.systemStatusBar statusItemWithLength:NSSquareStatusItemLength];
        NSStatusBarButton *button=tray.item.button;
        button.target=tray;
        button.action=@selector(clicked:);
        button.toolTip=@"CyberHand Harness";
        [button sendActionOn:NSEventMaskLeftMouseUp | NSEventMaskRightMouseUp];
        return (__bridge_retained void *)tray;
    }
}

// Add new combinations before removing old ones. A failed reservation
// rolls back only the additions and keeps the user's working shortcut.
int ch_tray_bind(void *ptr,const uint32_t *bindings,size_t count) {
    @autoreleasepool {
        CHTray *tray=(__bridge CHTray *)ptr;
        NSMutableDictionary *next=[NSMutableDictionary dictionary];
        for (size_t i=0;i<count;i++) {
            uint32_t bits=bindings[i];
            uint32_t carbon=bits>>16;
            uint32_t modifiers=(bits>>8)&0xff;
            uint32_t flags=((modifiers&1)?optionKey:0) | ((modifiers&2)?controlKey:0) |
                           ((modifiers&4)?shiftKey:0) | ((modifiers&8)?cmdKey:0);
            NSNumber *key=@(bits&0xffff);
            if (tray.keys[key]) { next[key]=tray.keys[key]; continue; }
            if (next[key]) continue;
            EventHotKeyRef ref=NULL;
            EventHotKeyID id={product,key.unsignedIntValue};
            OSStatus result=RegisterEventHotKey(carbon,flags,id,GetApplicationEventTarget(),0,&ref);
            if (result!=noErr) {
                for (NSNumber *added in next)
                    if (!tray.keys[added]) UnregisterEventHotKey([next[added] pointerValue]);
                return (int)i+1;
            }
            next[key]=[NSValue valueWithPointer:ref];
        }
        for (NSNumber *key in tray.keys) if (!next[key]) {
            UnregisterEventHotKey([tray.keys[key] pointerValue]);
            [tray.pressed removeObject:key];
        }
        tray.keys=next;
        return 0;
    }
}

void ch_tray_image(void *ptr,const uint8_t *rgba,const uint8_t *title,size_t length) {
    @autoreleasepool {
        CHTray *tray=(__bridge CHTray *)ptr;
        NSBitmapImageRep *rep=[[NSBitmapImageRep alloc] initWithBitmapDataPlanes:NULL pixelsWide:32 pixelsHigh:32
            bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES isPlanar:NO colorSpaceName:NSDeviceRGBColorSpace
            bitmapFormat:NSBitmapFormatAlphaNonpremultiplied bytesPerRow:128 bitsPerPixel:32];
        if (!rep) return;
        memcpy(rep.bitmapData,rgba,32*32*4);
        rep.size=NSMakeSize(18,18);
        NSImage *icon=[[NSImage alloc] initWithSize:rep.size];
        [icon addRepresentation:rep];
        icon.template=NO;
        tray.item.button.image=icon;
        tray.item.button.toolTip=[[NSString alloc] initWithBytes:title length:length encoding:NSUTF8StringEncoding];
    }
}

void ch_tray_close(void *ptr) {
    @autoreleasepool {
        CHTray *tray=CFBridgingRelease(ptr);
        for (NSValue *ref in tray.keys.allValues) UnregisterEventHotKey(ref.pointerValue);
        RemoveEventHandler(tray.handler);
        tray.item.button.target=nil;
        if (tray.item) [NSStatusBar.systemStatusBar removeStatusItem:tray.item];
    }
}
