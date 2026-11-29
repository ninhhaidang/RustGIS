//! The text field of iOS's own that a field of the front end's opens
//! ([`Platform::enter_text`](rustgis_engine::platform::Platform::enter_text)): a bar docked above
//! the soft keyboard, with what the field is for, a `UITextField` (a `UITextView` for several
//! lines) and Done. It gives UIKit's own typing: paste, suggestions, autocorrection, dictation and
//! the password manager.
//!
//! What it holds is sent as it changes ([`Typed::Text`]), and once more as it closes where that
//! is new (closing ends a word still being composed, and takes a correction UIKit was offering).
//! Done, a tap beside the bar, Return on a single line, the keyboard's own key that puts it away
//! and the phone being turned close it.

use super::{Shared, safe_area, wake};
use crate::typed::{changed, hidden, replaced, several_lines};
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_foundation::{NSObject as Object, NSPoint, NSRange, NSRect, NSSize, NSString};
use objc2_ui_kit::{
    NSObjectUIAccessibility, UIButton, UIButtonType, UIColor, UIControl, UIControlEvents, UIControlState, UIFont, UIKeyboardType, UILabel,
    UIScrollViewDelegate, UITextAutocapitalizationType, UITextAutocorrectionType, UITextBorderStyle, UITextContentTypePassword,
    UITextField, UITextFieldDelegate, UITextInput, UITextSmartDashesType, UITextSmartInsertDeleteType, UITextSmartQuotesType,
    UITextSpellCheckingType, UITextView, UITextViewDelegate, UIView, UIWindow,
};
use rustgis_engine::platform::{Event, TextEntry, TextKind, Typed};
use rustgis_ui_egui::i18n;
use std::cell::{Cell, RefCell};
use std::sync::Arc;

/// The bar's margin and the gap between its parts, in points.
const GAP: f64 = 10.0;
/// The height of its label.
const LABEL: f64 = 20.0;
/// The height of a single line and of Done, and the height of several lines.
const LINE: f64 = 40.0;
const LINES: f64 = 110.0;
/// The width of Done.
const DONE: f64 = 72.0;

/// What is typed into.
enum Input {
    Line(Retained<UITextField>),
    Lines(Retained<UITextView>),
}

impl Input {
    /// The view placed in the bar and given the keyboard, whichever it is.
    fn view(&self) -> &UIView {
        match self {
            Input::Line(field) => field,
            Input::Lines(view) => view,
        }
    }

    /// All it holds, a word still being composed included.
    fn text(&self) -> String {
        match self {
            Input::Line(field) => field.text().map(|t| t.to_string()).unwrap_or_default(),
            Input::Lines(view) => view.text().to_string(),
        }
    }
}

pub(super) struct EntryIvars {
    shared: Arc<Shared>,
    /// The front end's name for the field ([`TextEntry::id`]).
    id: String,
    /// What the front end was last told it holds.
    sent: RefCell<String>,
    closed: Cell<bool>,
    /// It is being closed: UIKit's callbacks as it lets go of the keyboard don't close it again.
    closing: Cell<bool>,
    /// What is typed is hidden, and let go of once it is told.
    secret: bool,
    /// What the bar was last laid out for: the window's size, its safe area and the keyboard.
    placed: Cell<Option<[f64; 7]>>,
    /// Whether the window was wider than tall as it opened.
    wide: bool,
    /// Under the bar, over the window: a tap on it closes the field.
    beside: Retained<UIControl>,
    bar: Retained<UIView>,
    label: Retained<UILabel>,
    done: Retained<UIButton>,
    input: Input,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and this class doesn't implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RustGISTextEntry"]
    #[ivars = EntryIvars]
    pub(super) struct Entry;

    unsafe impl NSObjectProtocol for Entry {}

    unsafe impl UIScrollViewDelegate for Entry {}

    unsafe impl UITextFieldDelegate for Entry {
        #[unsafe(method(textFieldShouldReturn:))]
        fn returned(&self, _field: &UITextField) -> bool {
            self.close();
            false
        }

        /// A secret's change is made here, not by UIKit, which empties a hidden field on the first
        /// one after it opens: a key changed by a character would be replaced by it. The value is
        /// the one kept here, as its field shows another for it ([`hidden`]).
        #[unsafe(method(textField:shouldChangeCharactersInRange:replacementString:))]
        fn change_line(&self, field: &UITextField, range: NSRange, with: &NSString) -> bool {
            if self.ivars().secret {
                let (value, caret) = replaced(&self.ivars().sent.borrow(), range.location, range.length, &with.to_string());
                field.setText(Some(&NSString::from_str(&hidden(&value))));
                // Setting the text puts the caret at its end.
                if let Some(at) = field.positionFromPosition_offset(&field.beginningOfDocument(), caret as isize) {
                    field.setSelectedTextRange(field.textRangeFromPosition_toPosition(&at, &at).as_deref());
                }
                self.tell(value);
            }
            !self.ivars().secret
        }

        #[unsafe(method(textFieldDidEndEditing:))]
        fn line_ended(&self, _field: &UITextField) {
            self.close();
        }
    }

    unsafe impl UITextViewDelegate for Entry {
        #[unsafe(method(textViewDidChange:))]
        fn lines_changed(&self, _view: &UITextView) {
            self.report();
        }

        #[unsafe(method(textViewDidEndEditing:))]
        fn lines_ended(&self, _view: &UITextView) {
            self.close();
        }
    }

    impl Entry {
        #[unsafe(method(changed:))]
        fn changed(&self, _sender: &Object) {
            self.report();
        }

        #[unsafe(method(done:))]
        fn done(&self, _sender: &Object) {
            self.close();
        }
    }
);

impl Entry {
    /// Opens the field over `window`, above a soft keyboard `keyboard` points tall, and gives it
    /// the keyboard. An error when it can't: nothing is left on the screen.
    pub(super) fn open(
        mtm: MainThreadMarker,
        shared: Arc<Shared>,
        window: &UIWindow,
        entry: &TextEntry,
        keyboard: &dyn Fn() -> f64,
    ) -> Result<Retained<Entry>, String> {
        let input =
            input(mtm, entry).ok_or_else(|| i18n::fmt("The text box wasn't opened: this system doesn't hide what is typed in it.", &[]))?;
        let this = Self::alloc(mtm).set_ivars(EntryIvars {
            shared,
            id: entry.id.clone(),
            sent: RefCell::new(entry.value.clone()),
            closed: Cell::new(false),
            closing: Cell::new(false),
            secret: entry.kind == TextKind::Secret,
            placed: Cell::new(None),
            wide: wide(window),
            beside: UIControl::new(mtm),
            bar: UIView::new(mtm),
            label: UILabel::new(mtm),
            done: UIButton::buttonWithType(UIButtonType::System, mtm),
            input,
        });
        // SAFETY: NSObject's `init` on a freshly allocated object.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        let parts = this.ivars();
        parts.label.setText(Some(&NSString::from_str(&entry.label)));
        // VoiceOver says what the field is for, and leaves out what is under the bar.
        parts.input.view().setAccessibilityLabel(Some(&NSString::from_str(&entry.label)), mtm);
        parts.bar.setAccessibilityViewIsModal(true, mtm);
        // SAFETY: a font and a color UIKit gives, set on a label made here.
        unsafe {
            parts.label.setFont(Some(&UIFont::systemFontOfSize(13.0)));
            parts.label.setTextColor(Some(&UIColor::secondaryLabelColor()));
        }
        parts.done.setTitle_forState(Some(&NSString::from_str(&entry.done)), UIControlState::Normal);
        parts.bar.setBackgroundColor(Some(&UIColor::systemBackgroundColor()));
        // SAFETY: the actions are this class's own methods, taking the sender. UIKit holds targets
        // and delegates weakly: `Ios` holds this while it is open.
        unsafe {
            parts.done.addTarget_action_forControlEvents(Some(&this), sel!(done:), UIControlEvents::TouchUpInside);
            parts.beside.addTarget_action_forControlEvents(Some(&this), sel!(done:), UIControlEvents::TouchDown);
            match &parts.input {
                Input::Line(field) => {
                    field.addTarget_action_forControlEvents(Some(&this), sel!(changed:), UIControlEvents::EditingChanged);
                    field.setDelegate(Some(ProtocolObject::from_ref(&*this)));
                }
                Input::Lines(view) => view.setDelegate(Some(ProtocolObject::from_ref(&*this))),
            }
        }
        for part in [&*parts.label as &UIView, parts.input.view(), &parts.done] {
            parts.bar.addSubview(part);
        }
        // In the window, not in winit's view: that takes the keyboard (`UIKeyInput`), and UIKit hands
        // it on to it when a field inside it lets go, so it would stay up.
        window.addSubview(&parts.beside);
        window.addSubview(&parts.bar);
        this.place(window, keyboard());
        if !parts.input.view().becomeFirstResponder() {
            // Not open, so no close is told: the caller is told it couldn't be opened.
            parts.closed.set(true);
            this.remove();
            return Err(i18n::fmt("The text box couldn't be opened just now: try again.", &[]));
        }
        // The keyboard's height is known once it is asked for.
        this.place(window, keyboard());
        Ok(this)
    }

    /// The window it is in, while it is in one.
    pub(super) fn window(&self) -> Option<Retained<UIWindow>> {
        self.ivars().bar.window()
    }

    /// Whether it is still on the screen.
    pub(super) fn is_open(&self) -> bool {
        !self.ivars().closed.get()
    }

    /// Whether `window` was turned since it opened. The soft keyboard of winit's window doesn't turn
    /// while it is up (winit's own doesn't either), so there is nothing to lay the bar out above.
    pub(super) fn turned(&self, window: &UIWindow) -> bool {
        self.ivars().wide != wide(window)
    }

    /// Lays the bar out over `window`, above the soft keyboard or, with none up (a hardware
    /// keyboard), above the safe area's bottom.
    pub(super) fn place(&self, window: &UIWindow, keyboard: f64) {
        let parts = self.ivars();
        let (size, safe) = (window.bounds().size, safe_area(window));
        let now = [size.width, size.height, safe.left, safe.top, safe.right, safe.bottom, keyboard];
        if parts.placed.replace(Some(now)) == Some(now) {
            return;
        }
        let tall = if matches!(parts.input, Input::Lines(_)) { LINES } else { LINE };
        // The safe area of winit's window stays as it was before the phone was turned, with what
        // the camera takes of a side still at the top: a wide window keeps clear of it on both sides.
        let side = if wide(window) { safe.top } else { 0.0 };
        let (left, right) = (safe.left.max(side).max(0.0) + GAP, safe.right.max(side).max(0.0) + GAP);
        // Never above the window's top, where a short window (a phone held sideways) leaves little
        // room: several lines are then fewer.
        let room = (size.height - keyboard.max(safe.bottom) - safe.top).max(LABEL + 3.0 * GAP + LINE);
        let tall = tall.min(room - LABEL - 3.0 * GAP);
        let height = LABEL + tall + 3.0 * GAP;
        let width = (size.width - left - right - DONE - GAP).max(0.0);
        let rect = |x: f64, y: f64, w: f64, h: f64| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        parts.beside.setFrame(rect(0.0, 0.0, size.width, size.height));
        parts.bar.setFrame(rect(0.0, size.height - keyboard.max(safe.bottom) - height, size.width, height));
        parts.label.setFrame(rect(left, GAP, width + GAP + DONE, LABEL));
        parts.input.view().setFrame(rect(left, LABEL + 2.0 * GAP, width, tall));
        parts.done.setFrame(rect(left + width + GAP, LABEL + 2.0 * GAP, DONE, LINE));
    }

    /// Tells the front end what the field holds, where that is new.
    fn report(&self) {
        let parts = self.ivars();
        if parts.closed.get() {
            return;
        }
        let text = parts.input.text();
        if changed(parts.secret, &parts.sent.borrow(), &text) {
            self.tell(text);
        }
    }

    /// Tells the front end it holds `text`, where that is new.
    fn tell(&self, text: String) {
        let parts = self.ivars();
        if parts.closed.get() || *parts.sent.borrow() == text {
            return;
        }
        parts.sent.replace(text.clone());
        parts.shared.add(Event::Typed(Typed::Text { id: parts.id.clone(), text }));
        wake(self.mtm());
    }

    /// Takes the field away: the last of what it holds is told, then that it closed. Once: letting
    /// go of the keyboard calls this again.
    pub(super) fn close(&self) {
        let parts = self.ivars();
        if parts.closed.get() || parts.closing.replace(true) {
            return;
        }
        // Both may change the text, the second by taking a correction offered: told before the close.
        match &parts.input {
            Input::Line(field) => field.unmarkText(),
            Input::Lines(view) => view.unmarkText(),
        }
        parts.input.view().resignFirstResponder();
        self.report();
        parts.closed.set(true);
        self.remove();
        parts.shared.add(Event::Typed(Typed::Closed { id: parts.id.clone(), failed: None }));
        wake(self.mtm());
    }

    /// Takes the bar off the screen, and lets go of a secret.
    fn remove(&self) {
        let parts = self.ivars();
        parts.bar.removeFromSuperview();
        parts.beside.removeFromSuperview();
        if parts.secret
            && let Input::Line(field) = &parts.input
        {
            field.setText(None);
            parts.sent.take();
        }
    }
}

fn wide(window: &UIWindow) -> bool {
    let size = window.bounds().size;
    size.width > size.height
}

/// The view `entry` is typed into, holding its value. A single line's value that has line breaks
/// (a value read from a file) is typed in several, as a `UITextField` would lose them. `None` for
/// a secret that can't be hidden.
fn input(mtm: MainThreadMarker, entry: &TextEntry) -> Option<Input> {
    let font = UIFont::systemFontOfSize(17.0);
    if several_lines(entry.kind, &entry.value) {
        let view = UITextView::new(mtm);
        view.setFont(Some(&font));
        view.setText(Some(&NSString::from_str(&entry.value)));
        // Nothing else shows where the box is.
        view.setBackgroundColor(Some(&UIColor::secondarySystemBackgroundColor()));
        if entry.kind == TextKind::Verbatim {
            keep_as_typed(&view);
        }
        return Some(Input::Lines(view));
    }
    let field = UITextField::new(mtm);
    field.setFont(Some(&font));
    field.setBorderStyle(UITextBorderStyle::RoundedRect);
    match entry.kind {
        TextKind::Secret => {
            if !set_secure(&field) {
                return None;
            }
            // SAFETY: a content type UIKit defines, an NSString.
            set_object(&field, sel!(setTextContentType:), unsafe { UITextContentTypePassword });
            set_choice(&field, sel!(setAutocorrectionType:), UITextAutocorrectionType::No.0);
            set_choice(&field, sel!(setAutocapitalizationType:), UITextAutocapitalizationType::None.0);
        }
        // Digits first, with signs, points and letters a key away: a pasted 1e3 stays whole, and
        // a number that can't be read is refused by the front end, not dropped here.
        TextKind::Number => {
            set_choice(&field, sel!(setKeyboardType:), UIKeyboardType::NumbersAndPunctuation.0);
            set_choice(&field, sel!(setAutocorrectionType:), UITextAutocorrectionType::No.0);
        }
        TextKind::Verbatim => keep_as_typed(&field),
        TextKind::Plain | TextKind::Lines => {}
    }
    let shown = if entry.kind == TextKind::Secret { hidden(&entry.value) } else { entry.value.clone() };
    field.setText(Some(&NSString::from_str(&shown)));
    Some(Input::Line(field))
}

// How a field is typed into (`UITextInputTraits`). UITextField answers these by forwarding them,
// having no methods of their names, and objc2's check of a message (with debug assertions on)
// aborts on a method it doesn't find: they are sent as they are, each once the field says it
// answers it.

/// `objc_msgSend` for a setter taking one `T`.
fn setter<T>() -> unsafe extern "C-unwind" fn(&UIView, Sel, T) {
    // SAFETY: objc_msgSend is called as the method it finds is declared; the callers below give
    // the type of that method's argument, an integer, a BOOL or an object pointer.
    unsafe { std::mem::transmute::<unsafe extern "C-unwind" fn(), unsafe extern "C-unwind" fn(&UIView, Sel, T)>(objc2::ffi::objc_msgSend) }
}

/// Hides what is typed into `field`. Whether it does now.
fn set_secure(field: &UIView) -> bool {
    let (set, get) = (sel!(setSecureTextEntry:), sel!(isSecureTextEntry));
    if !field.respondsToSelector(set) || !field.respondsToSelector(get) {
        return false;
    }
    // SAFETY: objc_msgSend, for a method that takes nothing and gives a BOOL.
    let ask = unsafe {
        std::mem::transmute::<unsafe extern "C-unwind" fn(), unsafe extern "C-unwind" fn(&UIView, Sel) -> Bool>(objc2::ffi::objc_msgSend)
    };
    // SAFETY: the field answers both, the first taking a BOOL and the second giving one.
    unsafe {
        setter::<Bool>()(field, set, Bool::YES);
        ask(field, get).as_bool()
    }
}

/// Has nothing typed into `field` put in another's place: no capital at the start, correction,
/// curly quote or long dash.
fn keep_as_typed(field: &UIView) {
    set_choice(field, sel!(setAutocorrectionType:), UITextAutocorrectionType::No.0);
    set_choice(field, sel!(setAutocapitalizationType:), UITextAutocapitalizationType::None.0);
    set_choice(field, sel!(setSpellCheckingType:), UITextSpellCheckingType::No.0);
    set_choice(field, sel!(setSmartQuotesType:), UITextSmartQuotesType::No.0);
    set_choice(field, sel!(setSmartDashesType:), UITextSmartDashesType::No.0);
    set_choice(field, sel!(setSmartInsertDeleteType:), UITextSmartInsertDeleteType::No.0);
}

/// Sets a choice (an `NSInteger`) of how `field` is typed into.
fn set_choice(field: &UIView, set: Sel, choice: isize) {
    if field.respondsToSelector(set) {
        // SAFETY: the field answers it, and the setters this is given take an NSInteger.
        unsafe { setter::<isize>()(field, set, choice) };
    }
}

/// Sets an object of how `field` is typed into.
fn set_object(field: &UIView, set: Sel, object: &NSString) {
    if field.respondsToSelector(set) {
        // SAFETY: the field answers it, and the setter this is given takes an NSString.
        unsafe { setter::<&NSString>()(field, set, object) };
    }
}
