// System input method (IME) bridge for the macOS command pill.
//
// The pill's content view IS this NSImageView subclass, so the same bitmap
// still renders the pill while the view also speaks NSTextInputClient.
// keyDown feeds interpretKeyEvents:, which lets the active input method
// (Pinyin, Sogou, Japanese IME, ...) compose and commit text. Draft and
// composition previews are queued as full snapshots for Rust to drain, so
// replacement ranges and UTF-16 offsets stay consistent across the bridge.
#import <AppKit/AppKit.h>
#import <Foundation/Foundation.h>
#include <stdbool.h>
#include <stdint.h>

enum {
    DD_INPUT_NONE = 0,
    // Full committed draft snapshot (UTF-8).
    DD_INPUT_DRAFT = 1,
    // Composition preview snapshot; empty clears the preview.
    DD_INPUT_MARKED = 2,
    DD_INPUT_ENTER = 3,
    DD_INPUT_ESCAPE = 4,
    // Caret moves reported by AppKit key commands (not consumed by the IME).
    DD_INPUT_LEFT = 5,
    DD_INPUT_RIGHT = 6,
    DD_INPUT_HOME = 7,
    DD_INPUT_END = 8,
    // Editing commands forwarded to Rust (which owns the draft and selection).
    DD_INPUT_COPY = 9,
    DD_INPUT_CUT = 10,
    DD_INPUT_SELECT_ALL = 11,
    // Clipboard text captured by AppKit for Cmd+V; Rust inserts it.
    DD_INPUT_PASTE = 12,
    // Shift + motion: extend the selection instead of moving the caret.
    DD_INPUT_SHIFT_LEFT = 13,
    DD_INPUT_SHIFT_RIGHT = 14,
    DD_INPUT_SHIFT_HOME = 15,
    DD_INPUT_SHIFT_END = 16,
};

void dd_input_view_set_window_focus(void *handle);

@interface DDInputEvent : NSObject
@property(nonatomic) int32_t kind;
@property(nonatomic, copy) NSString *text;
@end
@implementation DDInputEvent
@end

@interface DDInputView : NSImageView <NSTextInputClient>
@property(nonatomic) BOOL editing;
@property(nonatomic, strong) NSMutableString *draft;
@property(nonatomic, copy) NSString *markedText;
@property(nonatomic) NSRange markedSelectedRange;
@property(nonatomic) BOOL composingAtKeyDown;
@property(nonatomic, strong) NSMutableArray<DDInputEvent *> *queue;
@property(nonatomic, copy) NSString *lastPopped;
@property(nonatomic, strong) NSTextInputContext *imeContext;
@property(nonatomic) BOOL hasCaret;
@property(nonatomic) CGFloat caretX;
@property(nonatomic) CGFloat caretY;
@property(nonatomic) CGFloat caretHeight;
/// Insertion point in UTF-16 units inside the committed draft (0..draft.length).
@property(nonatomic) NSUInteger insertionPoint;
/// The insertion point moved inside the draft (click or a programmatic move);
/// Rust mirrors it so its next Text/Backspace lands at the same place.
@property(nonatomic) BOOL insertionChanged;
@end

@implementation DDInputView

- (instancetype)initWithFrame:(NSRect)frame {
    if ((self = [super initWithFrame:frame])) {
        _draft = [NSMutableString string];
        _markedText = @"";
        _markedSelectedRange = NSMakeRange(0, 0);
        _insertionPoint = 0;
        _insertionChanged = NO;
        _queue = [NSMutableArray array];
    }
    return self;
}

// NSView returns nil unless the view is editable. The pill is not an image
// editor, but it does implement NSTextInputClient, so own the context here.
// AppKit activates it when the view becomes first responder.
- (NSTextInputContext *)inputContext {
    if (!self.imeContext) {
        self.imeContext = [[NSTextInputContext alloc] initWithClient:self];
    }
    return self.imeContext;
}

- (BOOL)acceptsFirstResponder {
    return YES;
}

- (void)push:(int32_t)kind text:(NSString *)text {
    DDInputEvent *event = [DDInputEvent new];
    event.kind = kind;
    event.text = text ?: @"";
    [self.queue addObject:event];
}

- (void)emitDraft {
    [self push:DD_INPUT_DRAFT text:self.draft];
}

- (void)emitMarked {
    [self push:DD_INPUT_MARKED text:self.markedText ?: @""];
}

- (NSString *)documentText {
    if (self.markedText.length == 0) return self.draft;
    NSUInteger at = MIN(self.insertionPoint, self.draft.length);
    NSString *prefix = [self.draft substringToIndex:at];
    NSString *suffix = [self.draft substringFromIndex:at];
    return [NSString stringWithFormat:@"%@%@%@", prefix, self.markedText ?: @"", suffix];
}

- (NSRange)markedRangeInternal {
    if (self.markedText.length > 0) {
        return NSMakeRange(MIN(self.insertionPoint, self.draft.length), self.markedText.length);
    }
    return NSMakeRange(NSNotFound, 0);
}

static NSRange dd_clamp_range(NSRange range, NSUInteger length) {
    if (range.location == NSNotFound || range.location > length) {
        return NSMakeRange(length, 0);
    }
    NSUInteger maxLength = length - range.location;
    return NSMakeRange(range.location, MIN(range.length, maxLength));
}

- (void)commitMarkedText {
    if (self.markedText.length == 0) return;
    // Commit where the composition started (the caret), not always at the end.
    NSUInteger at = MIN(self.insertionPoint, self.draft.length);
    [self.draft insertString:self.markedText atIndex:at];
    self.insertionPoint = MIN(at + self.markedText.length, self.draft.length);
    self.insertionChanged = YES;
    self.markedText = @"";
    self.markedSelectedRange = NSMakeRange(0, 0);
    [self emitDraft];
    [self emitMarked];
}

- (void)discardComposition {
    if (self.markedText.length == 0) return;
    self.markedText = @"";
    self.markedSelectedRange = NSMakeRange(0, 0);
    if (self.imeContext) [self.imeContext discardMarkedText];
    [self emitMarked];
}

- (void)keyDown:(NSEvent *)event {
    if (!self.editing) return;
    NSEventModifierFlags mods =
        event.modifierFlags & NSEventModifierFlagDeviceIndependentFlagsMask;
    // Document-style editing shortcuts (Cmd+C/V/X/A). Without this the key
    // would reach the input method or produce a control character, so a draft
    // could not be copied or pasted. Clipboard text is read here and handed
    // to Rust, which owns the draft and selection.
    if ((mods & NSEventModifierFlagCommand) && self.markedText.length == 0) {
        NSString *key = [event.charactersIgnoringModifiers lowercaseString] ?: @"";
        if ([key isEqualToString:@"c"]) {
            [self push:DD_INPUT_COPY text:@""];
            return;
        }
        if ([key isEqualToString:@"x"]) {
            [self push:DD_INPUT_CUT text:@""];
            return;
        }
        if ([key isEqualToString:@"a"]) {
            [self push:DD_INPUT_SELECT_ALL text:@""];
            return;
        }
        if ([key isEqualToString:@"v"]) {
            NSString *paste = [[NSPasteboard generalPasteboard]
                stringForType:NSPasteboardTypeString];
            if (paste.length > 0) {
                [self push:DD_INPUT_PASTE text:paste];
            }
            return;
        }
    }
    // Arrows, Home and End move the caret (Shift extends the selection) when
    // no composition is active. They are handled here so an input method that
    // would otherwise swallow them cannot block caret movement in the
    // single-line pill. While composing, the input method keeps them.
    if (self.markedText.length == 0) {
        if ((mods & (NSEventModifierFlagCommand | NSEventModifierFlagControl |
                     NSEventModifierFlagOption)) == 0) {
            BOOL shift = (mods & NSEventModifierFlagShift) != 0;
            switch (event.keyCode) {
                case 123:
                    [self push:(shift ? DD_INPUT_SHIFT_LEFT : DD_INPUT_LEFT) text:@""];
                    return;
                case 124:
                    [self push:(shift ? DD_INPUT_SHIFT_RIGHT : DD_INPUT_RIGHT) text:@""];
                    return;
                case 126:
                case 115:
                    [self push:(shift ? DD_INPUT_SHIFT_HOME : DD_INPUT_HOME) text:@""];
                    return;
                case 125:
                case 119:
                    [self push:(shift ? DD_INPUT_SHIFT_END : DD_INPUT_END) text:@""];
                    return;
                default: break;
            }
        }
    }
    self.composingAtKeyDown = self.markedText.length > 0;
    [self interpretKeyEvents:@[event]];
    self.composingAtKeyDown = NO;
}

// MARK: NSTextInputClient

- (void)insertText:(id)string replacementRange:(NSRange)replacementRange {
    NSString *text = [string isKindOfClass:[NSAttributedString class]]
        ? [(NSAttributedString *)string string]
        : (NSString *)string;
    text = text ?: @"";
    BOOL hadMarked = self.markedText.length > 0;
    if (replacementRange.location != NSNotFound) {
        // An explicit replacement addresses the committed draft plus preview.
        NSString *doc = [self documentText];
        NSRange range = dd_clamp_range(replacementRange, doc.length);
        NSString *prefix = [doc substringToIndex:range.location];
        NSString *suffix = [doc substringFromIndex:range.location + range.length];
        NSString *next = [[prefix stringByAppendingString:text] stringByAppendingString:suffix];
        BOOL draftChanged = ![next isEqualToString:self.draft];
        self.draft = [next mutableCopy];
        self.markedText = @"";
        self.markedSelectedRange = NSMakeRange(0, 0);
        self.insertionPoint = MIN(range.location + text.length, self.draft.length);
        self.insertionChanged = YES;
        if (draftChanged) [self emitDraft];
        if (hadMarked) [self emitMarked];
        return;
    }
    // No explicit range: text replaces the preview at the caret, or is
    // inserted at the caret. The caret ends after the committed text.
    NSUInteger at = MIN(self.insertionPoint, self.draft.length);
    NSString *prefix = [self.draft substringToIndex:at];
    NSString *suffix = [self.draft substringFromIndex:at];
    NSString *next = [[prefix stringByAppendingString:text] stringByAppendingString:suffix];
    BOOL draftChanged = ![next isEqualToString:self.draft];
    self.draft = [next mutableCopy];
    self.markedText = @"";
    self.markedSelectedRange = NSMakeRange(0, 0);
    self.insertionPoint = MIN(at + text.length, self.draft.length);
    self.insertionChanged = YES;
    if (draftChanged) [self emitDraft];
    if (hadMarked) [self emitMarked];
}

- (void)setMarkedText:(id)string
        selectedRange:(NSRange)selectedRange
     replacementRange:(NSRange)replacementRange {
    NSString *text = [string isKindOfClass:[NSAttributedString class]]
        ? [(NSAttributedString *)string string]
        : (NSString *)string;
    text = text ?: @"";
    NSString *nextMarked;
    BOOL draftChanged = NO;
    NSUInteger insertedAt = 0;
    if (self.markedText.length > 0) {
        // A marked span sits at the caret (`insertionPoint`); replacementRange
        // is relative to the start of that span; NSNotFound replaces the whole
        // composition. Surrounding marked text stays marked.
        NSRange span = NSMakeRange(0, self.markedText.length);
        NSRange range = replacementRange.location == NSNotFound
            ? span
            : dd_clamp_range(replacementRange, span.length);
        insertedAt = range.location;
        NSString *prefix = [self.markedText substringToIndex:range.location];
        NSString *suffix =
            [self.markedText substringFromIndex:range.location + range.length];
        nextMarked = [[prefix stringByAppendingString:text] stringByAppendingString:suffix];
    } else {
        // No composition yet: replacementRange (if any) addresses the
        // committed document; NSNotFound starts the composition at the caret.
        NSRange doc = NSMakeRange(0, self.draft.length);
        NSRange range = replacementRange.location == NSNotFound
            ? NSMakeRange(self.insertionPoint, 0)
            : dd_clamp_range(replacementRange, doc.length);
        if (range.length > 0) {
            NSString *prefix = [self.draft substringToIndex:range.location];
            NSString *suffix = [self.draft substringFromIndex:range.location + range.length];
            self.draft = [[prefix stringByAppendingString:suffix] mutableCopy];
            draftChanged = YES;
        }
        if (replacementRange.location != NSNotFound) {
            // A composition replacing committed text starts where that text was.
            self.insertionPoint = MIN(range.location, self.draft.length);
            self.insertionChanged = YES;
        }
        nextMarked = text;
    }
    BOOL markedChanged = ![nextMarked isEqualToString:self.markedText];
    self.markedText = nextMarked;
    // Selection is relative to the inserted string and updates even when the
    // composition text is unchanged.
    NSUInteger location = MIN(selectedRange.location, text.length);
    NSUInteger length = MIN(selectedRange.length, text.length - location);
    self.markedSelectedRange = NSMakeRange(insertedAt + location, length);
    if (draftChanged) [self emitDraft];
    if (markedChanged) [self emitMarked];
}

- (void)unmarkText {
    // Unmarking turns the marked text into ordinary committed text.
    [self commitMarkedText];
}

- (BOOL)hasMarkedText {
    return self.markedText.length > 0;
}

- (NSRange)markedRange {
    return [self markedRangeInternal];
}

- (NSRange)selectedRange {
    NSUInteger at = MIN(self.insertionPoint, self.draft.length);
    if (self.markedText.length > 0) {
        return NSMakeRange(at + self.markedSelectedRange.location,
                           self.markedSelectedRange.length);
    }
    return NSMakeRange(at, 0);
}

- (NSAttributedString *)attributedSubstringForProposedRange:(NSRange)range
                                                actualRange:(NSRangePointer)actualRange {
    NSString *doc = [self documentText];
    if (range.location == NSNotFound || range.location > doc.length) {
        if (actualRange) *actualRange = NSMakeRange(NSNotFound, 0);
        return nil;
    }
    NSRange actual = dd_clamp_range(range, doc.length);
    if (actualRange) *actualRange = actual;
    return [[NSAttributedString alloc] initWithString:[doc substringWithRange:actual]];
}

- (NSArray<NSAttributedStringKey> *)validAttributesForMarkedText {
    return @[];
}

- (NSRect)firstRectForCharacterRange:(NSRange)range
                         actualRange:(NSRangePointer)actualRange {
    // The returned rect is always the end caret, so report the insertion
    // point it corresponds to instead of echoing the requested range.
    if (actualRange) *actualRange = NSMakeRange([self documentText].length, 0);
    NSWindow *window = self.window;
    NSRect frame = window ? window.frame : NSZeroRect;
    if (!self.hasCaret) {
        return NSMakeRect(frame.origin.x + 16.0, frame.origin.y + 4.0, 1.0,
                          MAX(frame.size.height - 8.0, 1.0));
    }
    return NSMakeRect(frame.origin.x + self.caretX, frame.origin.y + self.caretY, 1.0,
                      MAX(self.caretHeight, 1.0));
}

- (NSUInteger)characterIndexForPoint:(NSPoint)point {
    return [self documentText].length;
}

- (void)doCommandBySelector:(SEL)selector {
    if (selector == @selector(insertNewline:) ||
        selector == @selector(insertNewlineIgnoringFieldEditor:) ||
        selector == @selector(insertLineBreak:)) {
        // A Return that enters while composition is active belongs to the
        // input method: it commits the composition (possibly the IME already
        // called insertText:) and must never submit the draft.
        if (self.composingAtKeyDown || self.markedText.length > 0) {
            [self commitMarkedText];
            return;
        }
        [self push:DD_INPUT_ENTER text:@""];
        return;
    }
    if (selector == @selector(deleteBackward:)) {
        if (self.markedText.length == 0) {
            NSUInteger at = MIN(self.insertionPoint, self.draft.length);
            if (at > 0) {
                NSRange composed = [self.draft rangeOfComposedCharacterSequenceAtIndex:at - 1];
                [self.draft deleteCharactersInRange:composed];
                self.insertionPoint = composed.location;
                self.insertionChanged = YES;
                [self emitDraft];
            }
        }
        return;
    }
    if (selector == @selector(deleteForward:)) {
        if (self.markedText.length == 0) {
            NSUInteger at = MIN(self.insertionPoint, self.draft.length);
            if (at < self.draft.length) {
                NSRange composed = [self.draft rangeOfComposedCharacterSequenceAtIndex:at];
                [self.draft deleteCharactersInRange:composed];
                self.insertionChanged = YES;
                [self emitDraft];
            }
        }
        return;
    }
    if (selector == @selector(moveLeft:) || selector == @selector(moveBackward:) ||
        selector == @selector(moveRight:) || selector == @selector(moveForward:)) {
        // An input method that passed the arrow through ends its preview;
        // the caret then moves through the committed draft.
        [self discardComposition];
        BOOL left = (selector == @selector(moveLeft:) || selector == @selector(moveBackward:));
        [self push:(left ? DD_INPUT_LEFT : DD_INPUT_RIGHT) text:@""];
        return;
    }
    if (selector == @selector(moveUp:)) {
        [self discardComposition];
        [self push:DD_INPUT_HOME text:@""];
        return;
    }
    if (selector == @selector(moveDown:)) {
        [self discardComposition];
        [self push:DD_INPUT_END text:@""];
        return;
    }
    if (selector == @selector(moveToBeginningOfLine:) ||
        selector == @selector(moveToBeginningOfDocument:)) {
        [self discardComposition];
        [self push:DD_INPUT_HOME text:@""];
        return;
    }
    if (selector == @selector(moveToEndOfLine:) ||
        selector == @selector(moveToEndOfDocument:)) {
        [self discardComposition];
        [self push:DD_INPUT_END text:@""];
        return;
    }
    if (selector == @selector(cancelOperation:)) {
        if (self.markedText.length > 0) {
            self.markedText = @"";
            self.markedSelectedRange = NSMakeRange(0, 0);
            if (self.imeContext) [self.imeContext discardMarkedText];
            [self emitMarked];
        } else {
            [self push:DD_INPUT_ESCAPE text:@""];
        }
        return;
    }
    // Other selectors (selection extension, word jumps) stay no-ops: the pill
    // is a single-line field with a insertion point, not a selection.
}

@end

void *dd_input_view_new(void) {
    DDInputView *view = [[DDInputView alloc] initWithFrame:NSMakeRect(0, 0, 1, 1)];
    return (__bridge_retained void *)view;
}

void dd_input_view_release(void *handle) {
    if (!handle) return;
    DDInputView *view = (__bridge_transfer DDInputView *)handle;
    (void)view;
}


void dd_input_view_set_caret(void *handle, bool present, double x, double yFromBottom, double height) {
    if (!handle) return;
    DDInputView *view = (__bridge DDInputView *)handle;
    view.hasCaret = present;
    view.caretX = x;
    view.caretY = yFromBottom;
    view.caretHeight = height;
}

void dd_input_view_set_editing(void *handle, bool editing) {
    if (!handle) return;
    DDInputView *view = (__bridge DDInputView *)handle;
    if (view.editing == editing) return;
    view.editing = editing;
    if (editing) {
        dd_input_view_set_window_focus(handle);
    } else {
        if (view.markedText.length > 0) {
            view.markedText = @"";
            if (view.imeContext) [view.imeContext discardMarkedText];
        }
        view.markedSelectedRange = NSMakeRange(0, 0);
        view.draft = [NSMutableString string];
        view.insertionPoint = 0;
        view.insertionChanged = NO;
        view.hasCaret = NO;
        [view.queue removeAllObjects];
        if (view.window) [view.window makeFirstResponder:nil];
    }
}

void dd_input_view_set_draft(void *handle, const char *utf8) {
    if (!handle) return;
    DDInputView *view = (__bridge DDInputView *)handle;
    NSString *text = utf8 ? [NSString stringWithUTF8String:utf8] : @"";
    if (![view.draft isEqualToString:text]) {
        view.draft = [NSMutableString stringWithString:text ?: @""];
    }
    view.insertionPoint = view.draft.length;
}

// Rust reports where its caret is (UTF-16 units into the draft) so IME
// callbacks and synthetic text land at the same place.
void dd_input_view_set_insertion(void *handle, size_t utf16) {
    if (!handle) return;
    DDInputView *view = (__bridge DDInputView *)handle;
    view.insertionPoint = MIN(utf16, view.draft.length);
    view.insertionChanged = NO;
}

// Report the IME's own insertion point when it moved (or -1 when unchanged
// since the last call), so Rust can mirror a click or arrow-key move.
long dd_input_view_take_insertion(void *handle) {
    if (!handle) return -1;
    DDInputView *view = (__bridge DDInputView *)handle;
    if (!view.insertionChanged) return -1;
    view.insertionChanged = NO;
    return (long)MIN(view.insertionPoint, view.draft.length);
}

void dd_input_view_set_window_focus(void *handle) {
    if (!handle) return;
    DDInputView *view = (__bridge DDInputView *)handle;
    if (!view.editing) return;
    // The non-activating panel becomes key on its own; activating the app
    // would steal focus from the app WorkDive is about to drive.
    if (view.window) {
        [view.window makeKeyWindow];
        [view.window makeFirstResponder:view];
    }
}

int32_t dd_input_view_pop_event(void *handle, const char **text) {
    if (text) *text = "";
    if (!handle) return DD_INPUT_NONE;
    DDInputView *view = (__bridge DDInputView *)handle;
    if (view.queue.count == 0) return DD_INPUT_NONE;
    DDInputEvent *event = view.queue.firstObject;
    [view.queue removeObjectAtIndex:0];
    view.lastPopped = event.text;
    if (text) *text = view.lastPopped.UTF8String;
    return event.kind;
}
