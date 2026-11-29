//! Cloudflare Workers `worker::Fetch`-backed [`HttpClient`] implementation.
//!
//! Because `worker::Fetch` wraps JavaScript `Promise` / `JsFuture`, this client's futures are
//! `!Send`, matching [`discord_http_core::followup::HttpClient`].

use discord_http_core::followup::{HttpClient, HttpMethod, HttpRequest, HttpResponse};
use js_sys::Uint8Array;
use wasm_bindgen::JsValue;
use worker::{Fetch, Headers, Method, Request, RequestInit};

/// [`HttpClient`] backed by Cloudflare Workers' global `fetch()` API.
#[derive(Debug, Clone, Copy, Default)]
pub struct WorkerHttpClient;

impl WorkerHttpClient {
    pub const fn new() -> Self {
        Self
    }
}

impl HttpClient for WorkerHttpClient {
    type Error = worker::Error;

    async fn execute(&self, request: HttpRequest) -> Result<HttpResponse, Self::Error> {
        let method = match request.method {
            HttpMethod::Get => Method::Get,
            HttpMethod::Post => Method::Post,
            HttpMethod::Patch => Method::Patch,
            HttpMethod::Put => Method::Put,
            HttpMethod::Delete => Method::Delete,
        };

        let headers = Headers::new();
        for (name, value) in &request.headers {
            headers.set(name, value)?;
        }

        let mut init = RequestInit::new();
        init.with_method(method).with_headers(headers);

        if let Some(body) = request.body {
            let js_body: JsValue = Uint8Array::from(body.as_slice()).into();
            init.with_body(Some(js_body));
        }

        let worker_req = Request::new_with_init(&request.url, &init)?;
        let mut resp = Fetch::Request(worker_req).send().await?;

        let status = resp.status_code();
        let resp_headers = resp.headers().entries().collect();
        let body = resp.bytes().await?;

        Ok(HttpResponse {
            status,
            headers: resp_headers,
            body,
        })
    }
}
