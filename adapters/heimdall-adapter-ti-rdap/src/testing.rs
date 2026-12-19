//! A scripted [`Transport`] for tests: answers by URL, as the reference's tests answer with
//! `httpx.MockTransport`, and records every URL asked. No network.

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;

use crate::{Body, Failure, Reply, Transport};

/// What a URL answers.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Reply {
        status: u16,
        location: Option<String>,
        retry_after: Option<String>,
        body: Vec<u8>,
    },
    /// The request fails (`httpx.ConnectError`, `httpx.ReadTimeout`, ...).
    Fail(Failure),
}

impl Answer {
    pub fn status(status: u16) -> Self {
        Answer::Reply { status, location: None, retry_after: None, body: Vec::new() }
    }

    pub fn ok(body: impl Into<Vec<u8>>) -> Self {
        Answer::Reply { status: 200, location: None, retry_after: None, body: body.into() }
    }

    pub fn with_body(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Answer::Reply { status, location: None, retry_after: None, body: body.into() }
    }

    pub fn redirect(status: u16, location: &str) -> Self {
        Answer::Reply { status, location: Some(location.to_owned()), retry_after: None, body: Vec::new() }
    }

    pub fn limited(retry_after: Option<&str>) -> Self {
        Answer::Reply {
            status: 429,
            location: None,
            retry_after: retry_after.map(str::to_owned),
            body: Vec::new(),
        }
    }
}

/// Answers by URL; any other URL gets `fallback`.
pub struct ScriptedTransport {
    pub routes: HashMap<String, Answer>,
    pub fallback: Answer,
    pub seen: Mutex<Vec<String>>,
}

impl ScriptedTransport {
    pub fn new(routes: HashMap<String, Answer>, fallback: Answer) -> Self {
        Self { routes, fallback, seen: Mutex::new(Vec::new()) }
    }

    /// The URLs asked, in order.
    pub fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }
}

struct Whole(Option<Vec<u8>>);

#[async_trait]
impl Body for Whole {
    async fn chunk(&mut self) -> Result<Option<Vec<u8>>, Failure> {
        Ok(self.0.take().filter(|b| !b.is_empty()))
    }
}

#[async_trait]
impl Transport for ScriptedTransport {
    async fn get(&self, url: &str) -> Result<Reply, Failure> {
        self.seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(url.to_owned());
        match self.routes.get(url).unwrap_or(&self.fallback).clone() {
            Answer::Fail(failure) => Err(failure),
            Answer::Reply { status, location, retry_after, body } => {
                Ok(Reply { status, location, retry_after, body: Box::new(Whole(Some(body))) })
            }
        }
    }
}
