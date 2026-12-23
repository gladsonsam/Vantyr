use std::time::{Duration, Instant};

use uiautomation::types::{ControlType, Handle, UIProperty};
use uiautomation::{UIAutomation, UIElement, UIMatcher};

use crate::{BrowserInfoError, BrowserType};

/// Windows whose address bar is remembered.
const MAX_ADDRESS_BARS: usize = 8;

/// Reads address bars through UI Automation, remembering where they are.
///
/// Every step of a search is a call into the browser process, so it is done once per window;
/// after that a read is one property query. Belongs to one thread (COM).
pub struct UrlReader {
    automation: UIAutomation,
    address_bars: Vec<AddressBar>,
}

struct AddressBar {
    window: isize,
    /// Set when the element is only good for the page it was found on.
    title: Option<String>,
    element: UIElement,
}

impl UrlReader {
    pub fn new() -> Result<Self, BrowserInfoError> {
        let automation =
            UIAutomation::new().map_err(|e| BrowserInfoError::PlatformError(e.to_string()))?;
        Ok(Self {
            automation,
            address_bars: Vec::new(),
        })
    }

    /// The URL shown by `window` (an `HWND`), or `None` when its address bar is empty.
    ///
    /// A window without a findable address bar is searched again until `patience` has passed.
    pub fn read(
        &mut self,
        window: isize,
        title: &str,
        browser: &BrowserType,
        patience: Duration,
    ) -> Result<Option<String>, BrowserInfoError> {
        // Firefox names nothing on the way to its URL bar, so the first edit field found is
        // trusted for the current page only.
        let title =
            matches!(browser, BrowserType::Firefox | BrowserType::Zen).then(|| title.to_owned());
        if let Some(i) = self.address_bars.iter().position(|b| b.window == window) {
            let known = &self.address_bars[i];
            // An empty bar is looked up again, in case the browser replaced it.
            if known.title == title
                && let Ok(Some(url)) = value(&known.element)
            {
                return Ok(Some(url));
            }
            self.address_bars.remove(i);
        }

        let start = Instant::now();
        let element = loop {
            match self.find(window, browser) {
                Ok(element) => break element,
                Err(e) if start.elapsed() >= patience => return Err(e),
                Err(_) => std::thread::sleep(Duration::from_millis(250)),
            }
        };
        let url = value(&element).map_err(failed)?;
        if self.address_bars.len() == MAX_ADDRESS_BARS {
            self.address_bars.remove(0);
        }
        self.address_bars.push(AddressBar {
            window,
            title,
            element,
        });
        Ok(url)
    }

    /// Search `window` once for its address bar.
    fn find(&self, window: isize, browser: &BrowserType) -> Result<UIElement, BrowserInfoError> {
        let toolbars: &[&str] = match browser {
            BrowserType::Firefox | BrowserType::Zen => &[],
            BrowserType::Chrome => &["ToolbarView"],
            // Edge has its own toolbar class; some versions use Chrome's.
            BrowserType::Edge => &["EdgeToolbarView", "ToolbarView"],
            other => {
                return Err(BrowserInfoError::BrowserDetectionFailed(format!(
                    "{other:?}"
                )));
            }
        };
        let window = self
            .automation
            .element_from_handle(Handle::from(window))
            .map_err(failed)?;
        let location = if toolbars.is_empty() {
            window
        } else {
            let toolbar = toolbars
                .iter()
                .find_map(|class| self.within(&window).classname(*class).find_first().ok())
                .ok_or_else(|| BrowserInfoError::UrlExtractionFailed("no toolbar".into()))?;
            self.within(&toolbar)
                .classname("LocationBarView")
                .find_first()
                .map_err(failed)?
        };
        self.within(&location)
            .control_type(ControlType::Edit)
            .find_first()
            .map_err(failed)
    }

    /// A single-pass search below `element`.
    fn within(&self, element: &UIElement) -> UIMatcher {
        self.automation
            .create_matcher()
            .from_ref(element)
            .timeout(0)
    }
}

/// The text in an address bar; an error means the element is gone.
fn value(element: &UIElement) -> uiautomation::Result<Option<String>> {
    let value = element.get_property_value(UIProperty::ValueValue)?;
    Ok(value.get_string().ok().filter(|url| !url.is_empty()))
}

fn failed(e: uiautomation::Error) -> BrowserInfoError {
    BrowserInfoError::UrlExtractionFailed(e.to_string())
}
