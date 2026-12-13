//! 领域层发给界面的事件。领域代码只认这个 trait，不认识 Tauri；应用壳用
//! `AppHandle::emit` 实现它，测试可以换成记录下来的替身。

use serde::Serialize;

/// 事件没能发出去。原因不往上带：界面没在听时也会失败，调用方只记一行日志。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EmitFailed;

pub trait EventSink: Send + Sync {
    fn emit_json(&self, event: &'static str, payload: serde_json::Value) -> Result<(), EmitFailed>;
}

/// 把载荷序列化后发出。序列化失败和发送失败一样处理。
pub fn emit<T: Serialize>(
    sink: &dyn EventSink,
    event: &'static str,
    payload: &T,
) -> Result<(), EmitFailed> {
    let payload = serde_json::to_value(payload).map_err(|_| EmitFailed)?;
    sink.emit_json(event, payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Recorded(Mutex<Vec<(&'static str, serde_json::Value)>>);

    impl EventSink for Recorded {
        fn emit_json(
            &self,
            event: &'static str,
            payload: serde_json::Value,
        ) -> Result<(), EmitFailed> {
            self.0.lock().unwrap().push((event, payload));
            Ok(())
        }
    }

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Progress {
        request_id: &'static str,
        completed_steps: u8,
    }

    #[test]
    fn emit_serializes_the_payload_once_with_its_wire_names() {
        let sink = Recorded::default();
        emit(
            &sink,
            "yeschoy://test",
            &Progress {
                request_id: "r1",
                completed_steps: 2,
            },
        )
        .unwrap();
        let recorded = sink.0.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0, "yeschoy://test");
        assert_eq!(
            recorded[0].1,
            serde_json::json!({"requestId": "r1", "completedSteps": 2})
        );
    }
}
