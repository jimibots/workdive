// Native window for the graphical first-launch setup wizard.
//
// The view displays a premultiplied RGBA bitmap (tiny-skia output) stretched to
// the window bounds, and forwards pointer, keyboard, scroll and close events
// to the Rust host through a single C callback. Layout, hit-testing and
// rendering all stay in Rust; this file only owns AppKit objects.
#import <AppKit/AppKit.h>
#import <Foundation/Foundation.h>
#include <stdint.h>
#include <string.h>
#include <stdlib.h>

// Event kinds pushed to the Rust host.
enum {
    DD_WIZARD_MOUSE_MOVED = 1,
    DD_WIZARD_MOUSE_DOWN = 2,
    DD_WIZARD_MOUSE_EXIT = 3,
    DD_WIZARD_KEY_DOWN = 4,
    DD_WIZARD_SCROLL = 5,
    DD_WIZARD_CLOSE_REQUEST = 6,
    DD_WIZARD_PASTE = 7,
    DD_WIZARD_COPY = 8,
};

typedef void (*DDWizardCallback)(int kind, double x, double y,
                                 const char *text, int keycode, int flags);

@class DDWizardView;

@interface DDWizardWindowDelegate : NSObject <NSWindowDelegate>
@property(nonatomic, assign) DDWizardCallback callback;
@end

@implementation DDWizardWindowDelegate
- (BOOL)windowShouldClose:(NSWindow *)sender {
    (void)sender;
    if (self.callback) self.callback(DD_WIZARD_CLOSE_REQUEST, 0, 0, NULL, 0, 0);
    return NO;
}
@end

@interface DDWizardView : NSView
@property(nonatomic, assign) DDWizardCallback callback;
@end

@implementation DDWizardView {
    CGImageRef _image;
}

- (void)dealloc {
    if (_image) CGImageRelease(_image);
}

- (void)setWizardImage:(CGImageRef)image {
    if (_image == image) return;
    CGImageRetain(image);
    if (_image) CGImageRelease(_image);
    _image = image;
    [self setNeedsDisplay:YES];
}

- (BOOL)isFlipped {
    return YES;
}

- (BOOL)acceptsFirstResponder {
    return YES;
}

- (void)updateTrackingAreas {
    [super updateTrackingAreas];
    for (NSTrackingArea *area in self.trackingAreas) {
        [self removeTrackingArea:area];
    }
    NSTrackingAreaOptions options =
        NSTrackingMouseMoved | NSTrackingMouseEnteredAndExited | NSTrackingActiveAlways |
        NSTrackingInVisibleRect;
    NSTrackingArea *area = [[NSTrackingArea alloc] initWithRect:NSZeroRect
                                                        options:options
                                                          owner:self
                                                       userInfo:nil];
    [self addTrackingArea:area];
}

- (void)drawRect:(NSRect)dirtyRect {
    (void)dirtyRect;
    if (!_image) return;
    CGContextRef ctx = [[NSGraphicsContext currentContext] CGContext];
    CGContextSaveGState(ctx);
    // The view is flipped (top-left origin); CGImage draws from the bottom.
    CGContextTranslateCTM(ctx, 0, self.bounds.size.height);
    CGContextScaleCTM(ctx, 1, -1);
    CGContextSetInterpolationQuality(ctx, kCGInterpolationHigh);
    CGContextDrawImage(ctx, CGRectMake(0, 0, self.bounds.size.width, self.bounds.size.height), _image);
    CGContextRestoreGState(ctx);
}

- (void)pushMouse:(int)kind event:(NSEvent *)event {
    if (!self.callback) return;
    NSPoint p = [self convertPoint:event.locationInWindow fromView:nil];
    self.callback(kind, p.x, p.y, NULL, 0, 0);
}

- (void)mouseMoved:(NSEvent *)event {
    [self pushMouse:DD_WIZARD_MOUSE_MOVED event:event];
}

- (void)mouseDown:(NSEvent *)event {
    [self pushMouse:DD_WIZARD_MOUSE_DOWN event:event];
}

- (void)mouseExited:(NSEvent *)event {
    (void)event;
    if (self.callback) self.callback(DD_WIZARD_MOUSE_EXIT, 0, 0, NULL, 0, 0);
}

- (void)keyDown:(NSEvent *)event {
    if (!self.callback) return;
    NSEventModifierFlags mods =
        event.modifierFlags & NSEventModifierFlagDeviceIndependentFlagsMask;
    if (mods & NSEventModifierFlagCommand) {
        NSString *chars = [event.charactersIgnoringModifiers lowercaseString] ?: @"";
        if ([chars isEqualToString:@"v"]) {
            NSString *paste = [[NSPasteboard generalPasteboard]
                stringForType:NSPasteboardTypeString];
            if (paste.length > 0) {
                self.callback(DD_WIZARD_PASTE, 0, 0, paste.UTF8String, 0, 0);
            }
        } else if ([chars isEqualToString:@"c"]) {
            // The host reads the open field and puts it on the pasteboard.
            self.callback(DD_WIZARD_COPY, 0, 0, NULL, 0, 0);
        } else if ([chars isEqualToString:@"q"] || [chars isEqualToString:@"w"]) {
            self.callback(DD_WIZARD_CLOSE_REQUEST, 0, 0, NULL, 0, 0);
        }
        return;
    }
    if (mods & (NSEventModifierFlagControl | NSEventModifierFlagOption)) {
        return;
    }
    NSString *chars = event.characters ?: @"";
    const char *utf8 = chars.UTF8String ?: "";
    self.callback(DD_WIZARD_KEY_DOWN, 0, 0, utf8, (int)event.keyCode, 0);
}

- (void)scrollWheel:(NSEvent *)event {
    if (!self.callback) return;
    self.callback(DD_WIZARD_SCROLL, 0, event.scrollingDeltaY, NULL, 0, 0);
}

@end

typedef struct DDWizardHandle {
    void *window;   // retained NSWindow *
    void *delegate; // retained DDWizardWindowDelegate *
} DDWizardHandle;

void *dd_wizard_open(const char *title, int width, int height,
                     DDWizardCallback callback, double *scale_out) {
    @autoreleasepool {
        NSRect frame = NSMakeRect(0, 0, width, height);
        NSUInteger style = NSWindowStyleMaskTitled | NSWindowStyleMaskClosable;
        NSWindow *window = [[NSWindow alloc] initWithContentRect:frame
                                                       styleMask:style
                                                         backing:NSBackingStoreBuffered
                                                           defer:NO];
        if (!window) return NULL;
        // The first-launch window is the foreground task: only the title bar
        // close button and Cmd+Q/W (reported to Rust) can dismiss it.
        [window setReleasedWhenClosed:NO];
        window.title = title ? [NSString stringWithUTF8String:title] : @"WorkDive";
        DDWizardWindowDelegate *delegate = [[DDWizardWindowDelegate alloc] init];
        delegate.callback = callback;
        window.delegate = delegate;

        DDWizardView *view = [[DDWizardView alloc] initWithFrame:frame];
        view.callback = callback;
        window.contentView = view;

        [window center];
        [window makeKeyAndOrderFront:nil];
        [window makeFirstResponder:view];
        [NSApp activateIgnoringOtherApps:YES];

        // Park the cursor over the window so hover state follows the pointer
        // as soon as the window opens.
        NSPoint mouse = [NSEvent mouseLocation];
        NSPoint local = [window convertPointFromScreen:mouse];
        if (NSPointInRect(local, frame)) {
            NSEvent *move = [NSEvent mouseEventWithType:NSEventTypeMouseMoved
                                               location:local
                                          modifierFlags:0
                                              timestamp:0
                                           windowNumber:window.windowNumber
                                                context:nil
                                            eventNumber:0
                                             clickCount:0
                                               pressure:0];
            if (move) [view mouseMoved:move];
        }

        DDWizardHandle *handle = calloc(1, sizeof(DDWizardHandle));
        if (!handle) return NULL;
        handle->window = (__bridge_retained void *)window;
        handle->delegate = (__bridge_retained void *)delegate;
        if (scale_out) {
            *scale_out = (double)window.backingScaleFactor;
        }
        return handle;
    }
}

static void dd_wizard_release_pixels(void *info, const void *data, size_t size) {
    (void)data;
    (void)size;
    free(info);
}

void dd_wizard_present(void *raw, const unsigned char *rgba, int width, int height) {
    if (!raw || !rgba || width <= 0 || height <= 0) return;
    @autoreleasepool {
        DDWizardHandle *handle = (DDWizardHandle *)raw;
        NSWindow *window = (__bridge NSWindow *)handle->window;
        DDWizardView *view = (DDWizardView *)window.contentView;

        // The Rust call returns right after this call, so the provider keeps
        // its own copy of the pixels instead of borrowing `rgba`.
        size_t bytes = (size_t)width * (size_t)height * 4;
        void *copy = malloc(bytes);
        if (!copy) return;
        memcpy(copy, rgba, bytes);
        CGDataProviderRef provider =
            CGDataProviderCreateWithData(copy, copy, bytes, dd_wizard_release_pixels);
        if (!provider) {
            free(copy);
            return;
        }
        CGColorSpaceRef space = CGColorSpaceCreateDeviceRGB();
        CGImageRef image = CGImageCreate((size_t)width, (size_t)height, 8, 32,
                                         (size_t)width * 4, space,
                                         kCGImageAlphaPremultipliedLast |
                                             kCGBitmapByteOrder32Big,
                                         provider, NULL, false, kCGRenderingIntentDefault);
        CGColorSpaceRelease(space);
        CGDataProviderRelease(provider);
        if (!image) return;
        [view setWizardImage:image];
        CGImageRelease(image);
    }
}

void dd_wizard_close(void *raw) {
    if (!raw) return;
    @autoreleasepool {
        DDWizardHandle *handle = (DDWizardHandle *)raw;
        NSWindow *window = (__bridge NSWindow *)handle->window;
        [window orderOut:nil];
        [window setDelegate:nil];
        window.contentView = nil;
        [window close];
        CFRelease(handle->window);
        CFRelease(handle->delegate);
        free(handle);
    }
}

void dd_wizard_set_clipboard(const char *utf8) {
    if (!utf8) return;
    @autoreleasepool {
        NSPasteboard *board = [NSPasteboard generalPasteboard];
        [board clearContents];
        NSString *text = [NSString stringWithUTF8String:utf8];
        if (text) {
            [board setString:text forType:NSPasteboardTypeString];
        }
    }
}

void dd_wizard_set_title(void *raw, const char *title) {
    if (!raw || !title) return;
    @autoreleasepool {
        DDWizardHandle *handle = (DDWizardHandle *)raw;
        NSWindow *window = (__bridge NSWindow *)handle->window;
        window.title = [NSString stringWithUTF8String:title];
    }
}
