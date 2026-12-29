// Public Accessibility API only. All AX objects stay on the blocking
// worker. The JSON descriptions cross to Rust by copy and contain no AX
// pointers. No method in this file can inject a key or pointer event.
#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>

static id attribute(AXUIElementRef element, NSString *name) {
    CFTypeRef result = NULL;
    if (!element || AXUIElementCopyAttributeValue(element, (__bridge CFStringRef)name, &result)
            != kAXErrorSuccess) return nil;
    return CFBridgingRelease(result);
}

static NSString *string(id value) {
    return [value isKindOfClass:NSString.class] ? value : @"";
}

static bool boolean(id value) {
    return [value isKindOfClass:NSNumber.class] && [value boolValue];
}

static bool secret(AXUIElementRef element) {
    return [string(attribute(element, @"AXSubrole")) isEqualToString:@"AXSecureTextField"] ||
        boolean(attribute(element, @"AXProtectedContent"));
}

static bool settable(AXUIElementRef element, NSString *name) {
    Boolean writable = false;
    return AXUIElementIsAttributeSettable(element, (__bridge CFStringRef)name, &writable)
        == kAXErrorSuccess && writable;
}

static NSArray *rectArray(AXUIElementRef element) {
    id pos = attribute(element, @"AXPosition");
    id size = attribute(element, @"AXSize");
    CGPoint p;
    CGSize s;
    if (!pos || !size || CFGetTypeID((__bridge CFTypeRef)pos) != AXValueGetTypeID() ||
        CFGetTypeID((__bridge CFTypeRef)size) != AXValueGetTypeID() ||
        !AXValueGetValue((__bridge AXValueRef)pos,kAXValueCGPointType,&p) ||
        !AXValueGetValue((__bridge AXValueRef)size,kAXValueCGSizeType,&s) ||
        !isfinite(p.x) || !isfinite(p.y) || !isfinite(s.width) || !isfinite(s.height) ||
        s.width <= 0 || s.height <= 0) return nil;
    return @[@(p.x),@(p.y),@(s.width),@(s.height)];
}

static char *encoded(id object) {
    if (!object || ![NSJSONSerialization isValidJSONObject:object]) return NULL;
    NSData *data = [NSJSONSerialization dataWithJSONObject:object options:0 error:NULL];
    if (!data) return NULL;
    char *json = malloc(data.length + 1);
    if (json) { memcpy(json, data.bytes, data.length); json[data.length] = 0; }
    return json;
}

bool ch_ax_trusted(void) {
    @autoreleasepool {
        if (AXIsProcessTrusted()) return true;
        NSDictionary *options = @{(__bridge id)kAXTrustedCheckOptionPrompt:@YES};
        return AXIsProcessTrustedWithOptions((__bridge CFDictionaryRef)options);
    }
}

void ch_ax_release(void *handle) {
    @autoreleasepool { (void)CFBridgingRelease(handle); }
}

// Window IDs are not AX attributes on all apps. Match the public window
// list by PID and geometry. If two windows are indistinguishable, decline
// the ambiguous binding instead of silently targeting the topmost one.
static uint32_t windowNumber(NSArray *rows, pid_t pid, NSArray *frame, NSString *title) {
    uint32_t found = 0, titled = 0;
    int matches = 0, titles = 0;
    if (!frame) return 0;
    for (NSDictionary *row in rows) {
        if ([row[(__bridge id)kCGWindowOwnerPID] intValue] != pid) continue;
        CGRect r;
        if (!CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)row[(__bridge id)kCGWindowBounds], &r)) continue;
        if (fabs(r.origin.x-[frame[0] doubleValue])>1 || fabs(r.origin.y-[frame[1] doubleValue])>1 ||
            fabs(r.size.width-[frame[2] doubleValue])>1 || fabs(r.size.height-[frame[3] doubleValue])>1) continue;
        found = [row[(__bridge id)kCGWindowNumber] unsignedIntValue];
        matches++;
        if (title.length && [title isEqualToString:string(row[(__bridge id)kCGWindowName])]) {
            titles++;
            titled = found;
        }
    }
    return matches == 1 ? found : (titles == 1 ? titled : 0);
}

void *ch_ax_windows(int32_t only, size_t *count) {
    @autoreleasepool {
        NSMutableArray *list = [NSMutableArray array];
        NSArray *rows = CFBridgingRelease(CGWindowListCopyWindowInfo(
            kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, kCGNullWindowID));
        NSWorkspace *workspace = NSWorkspace.sharedWorkspace;
        pid_t front = workspace.frontmostApplication.processIdentifier;
        NSMutableSet *seen = [NSMutableSet set];
        // Enumerate visible window owners, not every background daemon.
        // Limit the per-application message time if its UI is unresponsive.
        for (NSDictionary *row in rows) {
            NSNumber *number = row[(__bridge id)kCGWindowOwnerPID];
            pid_t pid = number.intValue;
            if (pid <= 0 || (only && pid != only) || pid == getpid() || [seen containsObject:number]) continue;
            [seen addObject:number];
            NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:pid];
            if (!app || app.isTerminated || !app.launchDate) continue;
            AXUIElementRef root = AXUIElementCreateApplication(pid);
            if (!root) continue;
            AXUIElementSetMessagingTimeout(root, 0.6f);
            id windows = attribute(root, @"AXWindows");
            id focused = pid == front ? attribute(root, @"AXFocusedWindow") : nil;
            CFRelease(root);
            if (![windows isKindOfClass:NSArray.class]) continue;
            for (id item in windows) {
                AXUIElementRef window = (__bridge AXUIElementRef)item;
                if (CFGetTypeID(window) != AXUIElementGetTypeID()) continue;
                AXUIElementSetMessagingTimeout(window, 0.6f);
                NSArray *bounds = rectArray(window);
                NSString *title = string(attribute(window, @"AXTitle"));
                uint32_t wid = windowNumber(rows,pid,bounds,title);
                if (!wid) continue;
                bool active = focused && CFEqual((__bridge CFTypeRef)focused,window);
                NSDictionary *info = @{@"pid":number,@"start":@((int64_t)(app.launchDate.timeIntervalSince1970*1000000)),
                    @"number":@(wid),@"title":title,@"app":app.localizedName ?: @"",
                    @"active":@(active),@"rect":bounds};
                [list addObject:@[info,item]];
                if (list.count >= 1024) break;
            }
            if (list.count >= 1024) break;
        }
        *count = list.count;
        return (__bridge_retained void *)list;
    }
}

char *ch_ax_window(void *handle, size_t index, void **root) {
    @autoreleasepool {
        NSArray *list = (__bridge NSArray *)handle;
        if (index >= list.count) return NULL;
        NSArray *row = list[index];
        *root = (__bridge_retained void *)row[1];
        return encoded(row[0]);
    }
}

void *ch_ax_children(void *handle, size_t start, size_t max, size_t *count, bool *more) {
    @autoreleasepool {
        AXUIElementRef element = handle;
        CFIndex length = 0;
        AXError status = AXUIElementGetAttributeValueCount(element, CFSTR("AXChildren"), &length);
        if (status != kAXErrorSuccess || length <= (CFIndex)start) return NULL;
        CFIndex n = MIN((size_t)length-start, max);
        *more = length > n+(CFIndex)start;
        if (n == 0) return NULL;
        CFArrayRef values = NULL;
        if (AXUIElementCopyAttributeValues(element,CFSTR("AXChildren"),(CFIndex)start,n,&values)
                != kAXErrorSuccess || !values) return NULL;
        *count = CFArrayGetCount(values);
        return (void *)values;
    }
}

void *ch_ax_child(void *handle, size_t index) {
    CFArrayRef array = handle;
    if (index >= (size_t)CFArrayGetCount(array)) return NULL;
    AXUIElementRef child = (AXUIElementRef)CFArrayGetValueAtIndex(array,index);
    if (!child || CFGetTypeID(child) != AXUIElementGetTypeID()) return NULL;
    AXUIElementSetMessagingTimeout(child, 0.6f);
    return (void *)CFRetain(child);
}

bool ch_ax_equal(void *a, void *b) { return CFEqual(a,b); }

// Fetch the role and password flag before any potentially sensitive
// attribute. Truncate giant strings before serializing them. Rust applies
// the final UTF-8 byte limit and emits the public truncation flag.
static NSString *clip(NSString *text, NSUInteger limit) {
    if (text.length <= limit) return text;
    if (CFStringIsSurrogateHighCharacter([text characterAtIndex:limit-1])) limit--;
    return [text substringToIndex:limit];
}

char *ch_ax_info(void *handle, bool detail) {
    @autoreleasepool {
        AXUIElementRef element = handle;
        NSString *role = string(attribute(element,@"AXRole"));
        if (!role.length) return NULL;
        bool secure = secret(element);
        id enabled = attribute(element,@"AXEnabled");
        NSMutableDictionary *info = [@{@"role":role,@"password":@(secure),
            @"enabled":@(enabled ? boolean(enabled) : true),
            @"focused":@(boolean(attribute(element,@"AXFocused"))),
            @"focusable":@(settable(element,@"AXFocused")),
            @"writable":@(settable(element,@"AXValue")),
            @"identifier":clip(string(attribute(element,@"AXIdentifier")),1024)} mutableCopy];
        NSArray *frame = rectArray(element);
        if (frame) info[@"rect"] = frame;
        if (!secure) {
            NSString *label = string(attribute(element,@"AXTitle"));
            if (!label.length) label = string(attribute(element,@"AXDescription"));
            id value = attribute(element, @"AXValue");
            if (!label.length && [role isEqualToString:@"AXStaticText"]) label = string(value);
            info[@"name"] = clip(label,1025);
            if ([value isKindOfClass:NSString.class]) info[@"value"] = clip(value, detail ? 65538 : 1026);
            if ([value isKindOfClass:NSNumber.class] && isfinite([value doubleValue])) info[@"value"] = value;
        }
        for (NSString *key in @[@"AXSelected",@"AXExpanded"]) {
            id val = attribute(element,key);
            if ([val isKindOfClass:NSNumber.class]) info[key] = @(boolean(val));
        }
        return encoded(info);
    }
}

bool ch_ax_blocked(void *handle) {
    @autoreleasepool {
        id sheets = attribute(handle, @"AXSheets");
        return [sheets isKindOfClass:NSArray.class] && [sheets count] > 0;
    }
}

// One operation per call. An AX messaging timeout is ambiguous, so never
// issue an alternate action after one may already have been accepted.
int ch_ax_action(void *handle, const char *verb, const char *value, int amount) {
    @autoreleasepool {
        AXUIElementRef e = handle;
        NSString *action = [NSString stringWithUTF8String:verb];
        if ([action isEqualToString:@"set-value"]) {
            NSString *text = [NSString stringWithUTF8String:value];
            return AXUIElementSetAttributeValue(e, CFSTR("AXValue"), (__bridge CFStringRef)text);
        }
        if ([action isEqualToString:@"focus"]) return AXUIElementSetAttributeValue(e,CFSTR("AXFocused"),kCFBooleanTrue);
        if ([action isEqualToString:@"select"]) return AXUIElementSetAttributeValue(e,CFSTR("AXSelected"),kCFBooleanTrue);
        if ([action isEqualToString:@"expand"] || [action isEqualToString:@"collapse"])
            return AXUIElementSetAttributeValue(e,CFSTR("AXExpanded"),
                [action isEqualToString:@"expand"] ? kCFBooleanTrue : kCFBooleanFalse);
        if ([action isEqualToString:@"scroll-to"]) return AXUIElementPerformAction(e,CFSTR("AXScrollToVisible"));
        if ([action isEqualToString:@"scroll"]) {
            bool vertical = !strcmp(value,"up") || !strcmp(value,"down");
            bool negative = !strcmp(value,"up") || !strcmp(value,"left");
            id object = attribute(e,vertical ? @"AXVerticalScrollBar" : @"AXHorizontalScrollBar");
            if (!object || CFGetTypeID((__bridge CFTypeRef)object) != AXUIElementGetTypeID())
                return kAXErrorAttributeUnsupported;
            AXUIElementRef bar = (__bridge AXUIElementRef)object;
            id current = attribute(bar,@"AXValue");
            if (![current isKindOfClass:NSNumber.class]) return kAXErrorNoValue;
            double to = [current doubleValue] + (negative ? -1 : 1)*amount/100.;
            NSNumber *next = @(fmax(0,fmin(1,to)));
            return AXUIElementSetAttributeValue(bar, CFSTR("AXValue"),(__bridge CFNumberRef)next);
        }
        if ([action isEqualToString:@"press"]) return AXUIElementPerformAction(e,CFSTR("AXPress"));
        return kAXErrorActionUnsupported;
    }
}

char *ch_ax_selected(int32_t pid) {
    @autoreleasepool {
        if (pid != NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier) return NULL;
        AXUIElementRef app = AXUIElementCreateApplication(pid);
        if (!app) return NULL;
        AXUIElementSetMessagingTimeout(app,0.6f);
        id focused = attribute(app,@"AXFocusedUIElement");
        CFRelease(app);
        if (!focused || CFGetTypeID((__bridge CFTypeRef)focused) != AXUIElementGetTypeID()) return NULL;
        AXUIElementRef e = (__bridge AXUIElementRef)focused;
        if (secret(e)) return NULL;
        NSString *text = string(attribute(e,@"AXSelectedText"));
        if (!text.length || text.length > 1048576 ||
            pid != NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier) return NULL;
        return encoded(@[text]);
    }
}

// Finder and document browsers expose selected rows or selected children.
// Accept only native file URLs on explicitly selected elements. Never turn
// arbitrary labels, pasted strings or remote URLs into filesystem paths.
static void appendSelected(AXUIElementRef e, NSMutableOrderedSet<NSString *> *paths) {
    id value = attribute(e,@"AXURL");
    NSURL *url = [value isKindOfClass:NSURL.class] ? value : nil;
    if (url.isFileURL && (!url.host.length || [url.host isEqualToString:@"localhost"]) &&
        url.path.isAbsolutePath && paths.count<64) [paths addObject:url.path];
}

char *ch_ax_selected_files(int32_t pid) {
    @autoreleasepool {
        if (pid != NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier) return NULL;
        AXUIElementRef app = AXUIElementCreateApplication(pid);
        if (!app) return NULL;
        AXUIElementSetMessagingTimeout(app,0.6f);
        id root = attribute(app,@"AXFocusedWindow");
        CFRelease(app);
        if (!root) return NULL;
        NSMutableArray *stack = [NSMutableArray arrayWithObject:root];
        NSMutableOrderedSet *paths = [NSMutableOrderedSet orderedSet];
        // A custom collection may repeat its parent as a child. Bound both
        // memory and the search duration, even without a selection.
        double end = NSProcessInfo.processInfo.systemUptime + 1.3;
        for (int walked=0; stack.count && walked<512 && paths.count<64; walked++) {
            if (NSProcessInfo.processInfo.systemUptime > end) break;
            id node=stack.lastObject;
            [stack removeLastObject];
            if (CFGetTypeID((__bridge CFTypeRef)node)!=AXUIElementGetTypeID()) continue;
            AXUIElementRef element=(__bridge AXUIElementRef)node;
            if (boolean(attribute(element,@"AXSelected"))) appendSelected(element,paths);
            for (NSString *key in @[@"AXSelectedChildren",@"AXSelectedRows"]) {
                id selected=attribute(element,key);
                if (![selected isKindOfClass:NSArray.class]) continue;
                for (id item in selected) {
                    if (paths.count>=64) break;
                    if (CFGetTypeID((__bridge CFTypeRef)item)==AXUIElementGetTypeID())
                        appendSelected((__bridge AXUIElementRef)item,paths);
                }
            }
            if (paths.count) break;
            CFArrayRef children=NULL;
            if (stack.count<512 && AXUIElementCopyAttributeValues(element,CFSTR("AXChildren"),0,
                    512-stack.count,&children)==kAXErrorSuccess && children) {
                [stack addObjectsFromArray:CFBridgingRelease(children)];
            }
        }
        if (!paths.count || pid != NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier) return NULL;
        return encoded(paths.array);
    }
}
