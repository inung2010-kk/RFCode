use crate::dto::*;
use url::Url;

const LINK_LIMIT: usize = 256;
pub struct LinkBroker {
    generation: u64,
    links: Vec<(Handle, Url)>,
}
impl LinkBroker {
    pub fn new(generation: u64) -> Self {
        Self { generation, links: Vec::with_capacity(LINK_LIMIT) }
    }
    pub fn reset(&mut self, generation: u64) {
        if generation != self.generation {
            self.links.clear();
            self.generation = generation;
        }
    }
    /// Called only on structured provider data. No JS command accepts a URL string.
    pub fn register(&mut self, url: &str) -> Option<(Handle, String)> {
        if url.len() > 8192 || url.chars().any(char::is_control) {
            return None;
        }
        let parsed = Url::parse(url).ok()?;
        if !matches!(parsed.scheme(), "https" | "http")
            || parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
        {
            return None;
        }
        // Query/fragment can be credentials. Keep the original only in the native broker.
        if let Some((id, _)) = self.links.iter().find(|(_, u)| u.as_str() == parsed.as_str()) {
            return Some((*id, parsed.host_str()?.to_owned()));
        }
        if self.links.len() == LINK_LIMIT {
            return None;
        }
        let id = opaque();
        let host = parsed.host_str()?.to_owned();
        self.links.push((id, parsed));
        Some((id, host))
    }
    pub fn native(&self, handle: Handle, generation: u64) -> Result<(String, String), RejectCode> {
        if generation != self.generation {
            return Err(RejectCode::StaleTarget);
        }
        let (_, url) = self.links.iter().find(|(h, _)| *h == handle).ok_or(RejectCode::StaleTarget)?;
        Ok((url.as_str().to_owned(), url.host_str().ok_or(RejectCode::InvalidRequest)?.to_owned()))
    }
}
