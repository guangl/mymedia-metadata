//! Command preconditions are evaluated on the same version as the write.
pub struct Transition {
    pub target: &'static str,
    pub allowed: &'static [&'static str],
    pub remember: &'static [&'static str],
    pub restore: bool,
    pub reset: bool,
    pub retrying: Option<&'static str>,
}

pub fn transition(action: &str) -> Option<Transition> {
    let mut step = Transition {
        target: "queued",
        allowed: &[],
        remember: &[],
        restore: false,
        reset: false,
        retrying: None,
    };
    match action {
        "pause" => {
            step.target = "paused";
            step.allowed = &["queued", "running", "review", "failed"];
            step.remember = &["review", "failed"];
        }
        "cancel" => {
            step.target = "cancelled";
            step.allowed = &["queued", "running", "paused", "review", "failed"];
        }
        "resume" => {
            step.allowed = &["paused"];
            step.restore = true;
        }
        "retry" => {
            step.allowed = &["failed"];
            step.reset = true;
            step.retrying = Some("queued");
        }
        _ => return None,
    }
    Some(step)
}

pub fn export_status(status: &str) -> &'static str {
    if status == "done" { "pending" } else { "" }
}

pub const APPLIED: &str = "已应用采集结果";
pub const ACTIVE: &str = "采集资料与缩略图";
