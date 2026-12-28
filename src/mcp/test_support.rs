//! MCP 工具单测共享支撑（仅 `cfg(test)` 编译）。

use std::sync::Mutex;

use async_trait::async_trait;
use rmcp::model::{CallToolResult, ContentBlock};
use serde_json::Value;

use crate::mcp::backend::{BackendError, RsiotBackend};

/// 假 backend：可预设 get 返回值 + 记录收到的 path/body（验证工具拼的 URL 与 body 正确）。
pub(crate) struct FakeBackend {
    pub(crate) get_value: Value,
    pub(crate) post_value: Value,
    pub(crate) paths: Mutex<Vec<String>>,
    pub(crate) posts: Mutex<Vec<(String, Value)>>,
    pub(crate) deletes: Mutex<Vec<String>>,
    /// 原始字节 POST：`(path, content_type, body)`。
    pub(crate) raw_posts: Mutex<Vec<(String, String, Vec<u8>)>>,
}

impl FakeBackend {
    pub(crate) fn new(get_value: Value) -> Self {
        Self {
            get_value,
            post_value: Value::Null,
            paths: Mutex::new(Vec::new()),
            posts: Mutex::new(Vec::new()),
            deletes: Mutex::new(Vec::new()),
            raw_posts: Mutex::new(Vec::new()),
        }
    }

    /// 取出原始字节 POST 调用。
    pub(crate) fn recorded_raw_posts(&self) -> Vec<(String, String, Vec<u8>)> {
        self.raw_posts.lock().expect("raw posts lock").clone()
    }

    /// 取出收到的所有 path（get + post + put + delete）。
    pub(crate) fn recorded_paths(&self) -> Vec<String> {
        self.paths.lock().expect("paths lock").clone()
    }

    /// 取出收到的所有 (path, body) post/put 调用（验证写工具拼的 body）。
    pub(crate) fn recorded_posts(&self) -> Vec<(String, Value)> {
        self.posts.lock().expect("posts lock").clone()
    }

    /// 取出收到的所有 delete path。
    pub(crate) fn recorded_deletes(&self) -> Vec<String> {
        self.deletes.lock().expect("deletes lock").clone()
    }
}

#[async_trait]
impl RsiotBackend for FakeBackend {
    async fn get(&self, path: &str) -> Result<Value, BackendError> {
        self.paths
            .lock()
            .expect("paths lock")
            .push(path.to_string());
        Ok(self.get_value.clone())
    }

    async fn post(&self, path: &str, body: &Value) -> Result<Value, BackendError> {
        self.paths
            .lock()
            .expect("paths lock")
            .push(path.to_string());
        self.posts
            .lock()
            .expect("posts lock")
            .push((path.to_string(), body.clone()));
        Ok(self.post_value.clone())
    }

    async fn put(&self, path: &str, body: &Value) -> Result<Value, BackendError> {
        self.paths
            .lock()
            .expect("paths lock")
            .push(path.to_string());
        self.posts
            .lock()
            .expect("posts lock")
            .push((path.to_string(), body.clone()));
        Ok(self.post_value.clone())
    }

    async fn post_bytes(
        &self,
        path: &str,
        content_type: &str,
        body: Vec<u8>,
    ) -> Result<Value, BackendError> {
        self.paths
            .lock()
            .expect("paths lock")
            .push(path.to_string());
        self.raw_posts.lock().expect("raw posts lock").push((
            path.to_string(),
            content_type.to_string(),
            body,
        ));
        Ok(self.post_value.clone())
    }

    async fn delete(&self, path: &str) -> Result<Value, BackendError> {
        self.paths
            .lock()
            .expect("paths lock")
            .push(path.to_string());
        self.deletes
            .lock()
            .expect("deletes lock")
            .push(path.to_string());
        Ok(self.post_value.clone())
    }
}

/// 始终失败的 backend（测错误路径）。
pub(crate) struct ErrBackend;

#[async_trait]
impl RsiotBackend for ErrBackend {
    async fn get(&self, _: &str) -> Result<Value, BackendError> {
        Err(BackendError::Unreachable("connection refused".into()))
    }

    async fn post(&self, _: &str, _: &Value) -> Result<Value, BackendError> {
        Err(BackendError::Unreachable("connection refused".into()))
    }

    async fn put(&self, _: &str, _: &Value) -> Result<Value, BackendError> {
        Err(BackendError::Unreachable("connection refused".into()))
    }

    async fn post_bytes(&self, _: &str, _: &str, _: Vec<u8>) -> Result<Value, BackendError> {
        Err(BackendError::Unreachable("connection refused".into()))
    }

    async fn delete(&self, _: &str) -> Result<Value, BackendError> {
        Err(BackendError::Unreachable("connection refused".into()))
    }
}

/// 辅助：从 CallToolResult 取 Text 内容（成功路径断言用）。
pub(crate) fn text_of(result: &CallToolResult) -> &str {
    match &result.content[0] {
        ContentBlock::Text(t) => &t.text,
        other => panic!("expected Text, got {other:?}"),
    }
}
