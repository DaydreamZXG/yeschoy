//! 反馈入口。

use crate::feedback::{self, FeedbackKind};

#[tauri::command]
pub(crate) fn feedback_open(kind: FeedbackKind) -> Result<(), String> {
    feedback::feedback_open(kind)
}
