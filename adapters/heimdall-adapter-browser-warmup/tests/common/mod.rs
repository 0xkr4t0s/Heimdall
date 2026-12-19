//! A stand-in for Playwright's page (the parity generator's `StandInPage`): it records the URLs it is
//! sent to and can fail. A real Chromium is `heimdall-browser`'s to test; an adapter crate may not
//! depend on it.
#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use heimdall_adapter_sdk::browser_kit::BrowserPage;
use heimdall_adapter_sdk::{AdapterError, ErrorClass};

#[derive(Default)]
pub struct StandInPage {
    url: Mutex<String>,
    pub visited: Mutex<Vec<String>>,
    fail: Option<(ErrorClass, String)>,
}

impl StandInPage {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { url: Mutex::new("about:blank".to_owned()), ..Self::default() })
    }

    pub fn failing(class: ErrorClass, message: &str) -> Arc<Self> {
        Arc::new(Self {
            url: Mutex::new("about:blank".to_owned()),
            fail: Some((class, message.to_owned())),
            ..Self::default()
        })
    }

    pub fn visited(&self) -> Vec<String> {
        self.visited.lock().unwrap().clone()
    }
}

fn no(call: &str) -> AdapterError {
    AdapterError::parse_error(format!("the warm-up does not call page.{call}"))
}

#[async_trait]
impl BrowserPage for StandInPage {
    fn url(&self) -> String {
        self.url.lock().unwrap().clone()
    }

    async fn goto(&self, url: &str) -> Result<(), AdapterError> {
        self.visited.lock().unwrap().push(url.to_owned());
        if let Some((class, message)) = &self.fail {
            return Err(AdapterError::new(*class, message.clone()));
        }
        *self.url.lock().unwrap() = url.to_owned();
        Ok(())
    }

    async fn is_visible(&self, _selector: &str) -> Result<bool, AdapterError> {
        Err(no("is_visible"))
    }

    async fn click(&self, _selector: &str) -> Result<(), AdapterError> {
        Err(no("click"))
    }

    async fn screenshot_png(&self) -> Result<Vec<u8>, AdapterError> {
        Err(no("screenshot"))
    }

    async fn content(&self) -> Result<String, AdapterError> {
        Err(no("content"))
    }
}
