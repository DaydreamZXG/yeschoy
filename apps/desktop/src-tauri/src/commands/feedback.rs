//! 反馈入口。

use crate::feedback::{self, FeedbackKind, FeedbackSubmitRequest, FeedbackSubmitResponse};

#[tauri::command]
pub(crate) fn feedback_open(kind: FeedbackKind) -> Result<(), String> {
    feedback::feedback_open(kind)
}

#[tauri::command]
pub(crate) async fn feedback_submit(
    request: FeedbackSubmitRequest,
) -> Result<FeedbackSubmitResponse, String> {
    feedback::feedback_submit(request).await
}
