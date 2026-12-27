//! What screen readers get, beyond what GPUI has methods for.

use gpui::accesskit::{Live, Node};
use gpui::{Div, Role, SharedString, Stateful, div, prelude::*};

/// Text that a screen reader can read.
pub fn words(id: impl Into<gpui::ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    let text = text.into();
    // The name of a label is its value. Windows and Linux read nothing without it.
    let words = div().id(id).role(Role::Label).aria_value(text.clone());
    words.child(text)
}

/// Text that is more than that: a heading, or a button.
pub fn words_as(
    role: Role,
    id: impl Into<gpui::ElementId>,
    text: impl Into<SharedString>,
) -> Stateful<Div> {
    let text = text.into();
    let words = div().id(id).role(role).aria_label(text.clone());
    words.child(text)
}

/// Each element can have only one of these.
pub trait Spoken: Sized {
    fn told(self, tell: impl FnOnce(&mut Node) + 'static) -> Self;

    /// Read aloud as soon as it is there or changes, without the focus. Only for `words`: macOS
    /// reads the value.
    fn announced(self) -> Self {
        self.told(|node| node.set_live(Live::Polite))
    }

    /// Interrupts what is being read, for what went wrong.
    fn announced_now(self) -> Self {
        self.told(|node| node.set_live(Live::Assertive))
    }

    /// What lies behind it can't be reached.
    fn modal(self) -> Self {
        self.told(Node::set_modal)
    }

    /// More than one of what is in it can be selected.
    fn takes_several(self) -> Self {
        self.told(Node::set_multiselectable)
    }
}

impl Spoken for Stateful<Div> {
    fn told(self, tell: impl FnOnce(&mut Node) + 'static) -> Self {
        self.a11y_synthetic_children(move |builder| tell(builder.parent_node()))
    }
}

/// A button that does nothing right now. `look::off_if` also shows it.
pub fn off(button: Stateful<Div>) -> Stateful<Div> {
    button.told(Node::set_disabled)
}
