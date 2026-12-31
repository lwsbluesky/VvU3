pub use vvu3_core::translation::Target;

// The separate manual translator retains its original automatic direction.
pub fn target(job: &vvu3_core::AiRequest) -> Target {
    if job.operation == "translate_live" {
        if let Some(target) = std::env::var("VVU3_SUBTITLE_TARGET")
            .ok()
            .and_then(|s| Target::fixed(&s))
        {
            return target;
        }
    }
    Target::for_text(&job.text)
}

// Reuse at most one accepted exchange for pronouns and split sentences. No
// context across manual requests, skipped cues, seeks, long gaps or direction changes.
pub struct Previous {
    session: vvu3_core::SessionKey,
    id: u64,
    at: std::time::Instant,
    direction: Target,
    source: String,
    reply: String,
}
impl Previous {
    pub fn remember(job: &vvu3_core::AiRequest, reply: &str) -> Option<Self> {
        (job.operation == "translate_live" && job.text.len() <= 512 && reply.len() <= 512).then(
            || Self {
                session: job.session,
                id: job.id,
                at: std::time::Instant::now(),
                direction: target(job),
                source: job.text.clone(),
                reply: reply.into(),
            },
        )
    }
    pub fn include(&self, job: &vvu3_core::AiRequest, body: &mut serde_json::Value) {
        if job.operation != "translate_live"
            || self.session != job.session
            || self.id.checked_add(1) != Some(job.id)
            || self.at.elapsed().as_secs() >= 8
            || self.direction != target(job)
        {
            return;
        }
        if let Some(messages) = body["messages"].as_array_mut() {
            messages.splice(
                1..1,
                [
                    serde_json::json!({"role":"user","content":self.source}),
                    serde_json::json!({"role":"assistant","content":self.reply}),
                ],
            );
        }
    }
}
