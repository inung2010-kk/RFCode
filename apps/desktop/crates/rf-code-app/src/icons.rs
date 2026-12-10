//! RF Code's own icons (PIXEL icon direction, G3 set: 1, 3, 4, 6, 7, 8, 9, 10, 11, 12).
//!
//! Drawn here on a 16×16 grid: 1.5pt strokes with round caps and joins, filled only for Stop and
//! small dots. No external icon set and no SF Symbols copies. GPUI renders an SVG as a one-color
//! alpha mask, so the files use black and the view picks the color (`text_color`). The bytes are
//! static; the asset source never reads the disk.

use std::borrow::Cow;

use gpui::{AssetSource, SharedString, Svg, prelude::*, svg};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    /// 1 · Hide/Show sidebar.
    Sidebar,
    /// 3 · New session (G4: the engine has no session list yet, ATLAS 2026-12-11).
    NewSession,
    /// 4 · Branch.
    Branch,
    /// 6 · Workspace folder.
    Folder,
    /// 7 · Send.
    Send,
    /// 8 · Stop.
    Stop,
    /// 9 · Permission request: shield with "!".
    Shield,
    /// 10 · Check (Copied, allowed).
    Check,
    /// 11 · Close.
    Close,
    /// 12 · Disclosure chevron (Jump to latest).
    Chevron,
}

#[cfg(test)]
const HEAD: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="black" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">"#;

macro_rules! icon_svg {
    ($body:expr) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="black" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">"#,
            $body,
            "</svg>"
        )
    };
}

impl Icon {
    pub const ALL: [Icon; 10] = [
        Icon::Sidebar,
        Icon::NewSession,
        Icon::Branch,
        Icon::Folder,
        Icon::Send,
        Icon::Stop,
        Icon::Shield,
        Icon::Check,
        Icon::Close,
        Icon::Chevron,
    ];

    pub fn path(self) -> &'static str {
        match self {
            Icon::Sidebar => "icons/sidebar.svg",
            Icon::NewSession => "icons/new-session.svg",
            Icon::Branch => "icons/branch.svg",
            Icon::Folder => "icons/folder.svg",
            Icon::Send => "icons/send.svg",
            Icon::Stop => "icons/stop.svg",
            Icon::Shield => "icons/shield.svg",
            Icon::Check => "icons/check.svg",
            Icon::Close => "icons/close.svg",
            Icon::Chevron => "icons/chevron.svg",
        }
    }

    pub fn svg_source(self) -> &'static str {
        match self {
            Icon::Sidebar => icon_svg!(r#"<rect x="2" y="3" width="12" height="10" rx="3"/><path d="M5.5 6v4"/>"#),
            Icon::NewSession => icon_svg!(r#"<path d="M8 3.5v9M3.5 8h9"/>"#),
            Icon::Branch => icon_svg!(
                r#"<path d="M5 4.5v7M11 6.5c0 2.5-3 3-6 4.5"/><g fill="black" stroke="none"><circle cx="5" cy="3.5" r="1.25"/><circle cx="5" cy="12.5" r="1.25"/><circle cx="11" cy="5" r="1.25"/></g>"#
            ),
            Icon::Folder => icon_svg!(
                r#"<path d="M2.5 5.5v-1A1.5 1.5 0 0 1 4 3h2.5L8 4.5h4A1.5 1.5 0 0 1 13.5 6v5.5A1.5 1.5 0 0 1 12 13H4a1.5 1.5 0 0 1-1.5-1.5z"/>"#
            ),
            Icon::Send => icon_svg!(r#"<path d="M8 12.5v-9M4.5 7L8 3.5 11.5 7"/>"#),
            Icon::Stop => icon_svg!(r#"<rect x="4" y="4" width="8" height="8" rx="2" fill="black" stroke="none"/>"#),
            Icon::Shield => icon_svg!(
                r#"<path d="M8 2.5l4.5 1.75v3.5c0 3-2 4.75-4.5 5.75-2.5-1-4.5-2.75-4.5-5.75v-3.5z"/><path d="M8 5.75v2.75"/><circle cx="8" cy="10.6" r="0.9" fill="black" stroke="none"/>"#
            ),
            Icon::Check => icon_svg!(r#"<path d="M3.5 8.5l3 3 6-7"/>"#),
            Icon::Close => icon_svg!(r#"<path d="M4.5 4.5l7 7M11.5 4.5l-7 7"/>"#),
            Icon::Chevron => icon_svg!(r#"<path d="M4.5 6.5L8 10l3.5-3.5"/>"#),
        }
    }

    /// A decorative icon element: no role, so it stays out of the accessibility tree; the control
    /// around it carries the name.
    pub fn element(self) -> Svg {
        svg().path(self.path()).flex_none()
    }
}

/// Serves only the icons above.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        Ok(Icon::ALL.iter().find(|i| i.path() == path).map(|i| Cow::Borrowed(i.svg_source().as_bytes())))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(Icon::ALL.iter().map(|i| i.path()).filter(|p| p.starts_with(path)).map(SharedString::from).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_is_a_16pt_round_stroke_svg_served_from_memory() {
        let mut paths = Vec::new();
        for icon in Icon::ALL {
            let source = icon.svg_source();
            assert!(source.starts_with(HEAD), "{icon:?} uses the shared 16×16, 1.5pt round header");
            assert!(source.ends_with("</svg>"));
            assert!(!source.contains("<text") && !source.contains("href"), "no fonts or external refs");
            let loaded = Assets.load(icon.path()).unwrap().unwrap();
            assert_eq!(&*loaded, source.as_bytes());
            paths.push(icon.path());
        }
        paths.sort_unstable();
        paths.dedup();
        assert_eq!(paths.len(), 10, "ten distinct G3 icons");
        assert!(Assets.load("icons/search.svg").unwrap().is_none(), "G4 icons are not bundled");
        assert_eq!(Assets.list("icons/").unwrap().len(), 10);
    }
}
