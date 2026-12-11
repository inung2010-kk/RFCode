//! A disabled control (button, text field) that says so to assistive technology (GUARD3 G0 F8).
//!
//! GPUI 0.3.0 `Div` has no disabled flag for accessibility. This element wraps the visual button
//! (a plain, non-interactive `Div`) and writes `node.set_disabled()`, which AccessKit exposes on
//! macOS as `AXEnabled = false`. It has no click, focus or key handlers, so it cannot be activated
//! by pointer, keyboard or an accessibility press.

use gpui::{
    AnyElement, App, Bounds, ElementId, GlobalElementId, InspectorElementId, IntoElement, LayoutId, Pixels, Role,
    SharedString, Window, accesskit,
};

pub struct DisabledButton {
    id: ElementId,
    author_id: SharedString,
    label: SharedString,
    role: Role,
    /// Why it is disabled, read after the label (`AXHelp`).
    description: Option<SharedString>,
    child: AnyElement,
}

impl DisabledButton {
    pub fn new(id: impl Into<SharedString>, label: impl Into<SharedString>, child: impl IntoElement) -> Self {
        let id: SharedString = id.into();
        Self {
            id: id.clone().into(),
            author_id: id,
            label: label.into(),
            role: Role::Button,
            description: None,
            child: child.into_any_element(),
        }
    }

    /// Another disabled control, such as the composer while it cannot take text (G3).
    pub fn role(mut self, role: Role) -> Self {
        self.role = role;
        self
    }

    /// Why it cannot be used now, for assistive technology (G4-C: Send's reason).
    pub fn description(mut self, text: impl Into<SharedString>) -> Self {
        self.description = Some(text.into());
        self
    }
}

impl gpui::Element for DisabledButton {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn a11y_role(&self) -> Option<accesskit::Role> {
        Some(self.role)
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        node.set_author_id(self.author_id.to_string());
        node.set_label(self.label.to_string());
        if let Some(text) = &self.description {
            node.set_description(text.to_string());
        }
        node.set_disabled();
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}
