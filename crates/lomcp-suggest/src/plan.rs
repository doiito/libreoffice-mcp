//! All framing, dynamic Schema and output reserves count before a provider call.
use crate::{
    Error, Input, MAX_BATCHES, MAX_TAGS, Occurrence, Priority, Redactor, TagContext,
    model::valid_text,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const SYSTEM: &str = include_str!("../../../prompts/suggestions/1.0.0/system.txt");
const REGISTRY: &str = include_str!("../../../prompts/suggestions/registry.json");
#[derive(Clone, Serialize)]
pub struct PromptAsset {
    pub version: String,
    pub sha256: String,
    #[serde(skip)]
    pub(crate) system: &'static str,
}
impl PromptAsset {
    pub fn load(version: &str) -> Result<Self, Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Entry {
            version: String,
            system: String,
            sha256: String,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Registry {
            schema_version: u16,
            assets: Vec<Entry>,
        }
        let registry: Registry =
            serde_json::from_str(REGISTRY).map_err(|_| Error::InvalidPolicy)?;
        if registry.schema_version != 1 || registry.assets.len() != 1 || version != "1.0.0" {
            return Err(Error::InvalidPolicy);
        }
        let entry = &registry.assets[0];
        let hash = docx_template::sha256(SYSTEM.as_bytes());
        if entry.version != version || entry.system != "1.0.0/system.txt" || entry.sha256 != hash {
            return Err(Error::InvalidPolicy);
        }
        Ok(Self {
            version: version.into(),
            sha256: hash,
            system: SYSTEM,
        })
    }
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    pub context_budget_tokens: u32,
    pub batch_tags: usize,
    pub output_reserve_tokens: u32,
    pub max_job_tokens: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            context_budget_tokens: 8192,
            batch_tags: 40,
            output_reserve_tokens: 2048,
            max_job_tokens: 32768,
        }
    }
}
impl Limits {
    pub fn validate(&self) -> Result<(), Error> {
        if self.context_budget_tokens == 0
            || self.context_budget_tokens > 32768
            || !(1..=100).contains(&self.batch_tags)
            || self.output_reserve_tokens == 0
            || self.output_reserve_tokens >= self.context_budget_tokens
            || self.max_job_tokens == 0
            || self.max_job_tokens > 10_000_000
        {
            return Err(Error::InvalidPolicy);
        }
        Ok(())
    }
}
/// Deliberately not Debug: contains only the redacted data actually sent.
#[derive(Clone)]
pub struct CompletionRequest {
    pub(crate) asset: PromptAsset,
    pub(crate) contexts: Vec<TagContext>,
    pub(crate) user: String,
    pub(crate) hints: String,
    pub(crate) schema: Value,
    pub(crate) limits: Limits,
}
impl CompletionRequest {
    /// Restricted audit input from the same already-redacted semantic request.
    pub fn audit_prompt(&self) -> Result<crate::receipt::PrivatePrompt, Error> {
        crate::receipt::PrivatePrompt::from_request(self)
    }
    pub fn identity_digest(&self) -> String {
        docx_template::sha256(
            serde_json::json!({"revision":"request/v1","asset":self.asset,
            "system":self.asset.system,"contexts":self.contexts,"user":self.user,"hints":self.hints,
            "schema":self.schema,"limits":self.limits})
            .to_string()
            .as_bytes(),
        )
    }
    pub fn requested_tags(&self) -> BTreeSet<String> {
        self.contexts.iter().map(|c| c.tag.clone()).collect()
    }
    pub fn contexts(&self) -> &[TagContext] {
        &self.contexts
    }
    pub fn output_limit(&self) -> u32 {
        self.limits.output_reserve_tokens
    }
    pub fn conservative_input_tokens(&self) -> u64 {
        // Byte upper bound on either supported serialized protocol, plus framing.
        let model = "m".repeat(128);
        let chat = self.body(
            crate::provider::Protocol::OpenAiChat,
            &model,
            crate::provider::Format::JsonSchema,
        );
        let anthropic = self.body(
            crate::provider::Protocol::AnthropicMessages,
            &model,
            crate::provider::Format::JsonSchema,
        );
        let a = serde_json::to_vec(&chat).expect("typed request JSON").len();
        let b = serde_json::to_vec(&anthropic)
            .expect("typed request JSON")
            .len();
        a.max(b) as u64 + 256
    }
    pub fn reservation_tokens(&self) -> u64 {
        self.conservative_input_tokens() + u64::from(self.output_limit())
    }
    pub(crate) fn body(
        &self,
        protocol: crate::provider::Protocol,
        model: &str,
        format: crate::provider::Format,
    ) -> Value {
        use crate::provider::{Format, Protocol};
        match protocol {
            Protocol::OpenAiChat => {
                let mut body = json!({"model":model,"messages":[{"role":"system","content":self.asset.system},{"role":"user","content":self.user}],"max_completion_tokens":self.output_limit(),"stream":false,"n":1,"store":false});
                match format {
                    Format::JsonSchema => {
                        body["response_format"] = json!({"type":"json_schema","json_schema":{"name":"lomcp_suggestions","strict":true,"schema":self.schema}})
                    }
                    Format::JsonObject => body["response_format"] = json!({"type":"json_object"}),
                    Format::PromptJson => (),
                }
                body
            }
            Protocol::AnthropicMessages => {
                let mut body = json!({"model":model,"system":self.asset.system,"messages":[{"role":"user","content":self.user}],"max_tokens":self.output_limit(),"stream":false});
                if matches!(format, Format::JsonSchema) {
                    body["output_config"] =
                        json!({"format":{"type":"json_schema","schema":self.schema}})
                }
                body
            }
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Skipped {
    pub tag: String,
    pub reason: String,
}
pub struct Plan {
    pub asset: PromptAsset,
    pub batches: Vec<CompletionRequest>,
    pub skipped: Vec<Skipped>,
    pub selected_contexts: Vec<TagContext>,
    pub(crate) job_limit: u64,
}
fn schema(contexts: &[TagContext]) -> Value {
    let names: Vec<_> = contexts.iter().map(|c| c.tag.as_str()).collect();
    let mut fields = serde_json::Map::new();
    for name in &names {
        fields.insert(
            (*name).into(),
            json!({"type":"string","maxLength":crate::MAX_VALUE_BYTES}),
        );
    }
    let strings =
        json!({"type":"object","properties":fields,"required":names,"additionalProperties":false});
    json!({"type":"object","properties":{"values":strings,"evidence":strings,"uncertain":{"type":"array","items":{"type":"string","enum":names},"maxItems":contexts.len()}},"required":["values","evidence","uncertain"],"additionalProperties":false})
}
fn sanitize(redactor: &Redactor, source: &TagContext) -> Result<TagContext, Error> {
    if !valid_text(&source.tag, 256)
        || source.tag.is_empty()
        || source.occurrences.is_empty()
        || source.occurrences.len() > 64
    {
        return Err(Error::InvalidInput);
    }
    if source.title.as_ref().is_some_and(|s| !valid_text(s, 4096))
        || source.occurrences.iter().any(|o| {
            !valid_text(&o.before, 480)
                || !valid_text(&o.after, 480)
                || o.before.chars().count() > 120
                || o.after.chars().count() > 120
                || o.style.as_ref().is_some_and(|s| !valid_text(s, 4096))
                || o.section.as_ref().is_some_and(|s| !valid_text(s, 4096))
                || o.sibling_tags.len() > 32
                || o.sibling_tags.iter().any(|s| !valid_text(s, 256))
                || o.paragraph_1based == 0
                || !valid_text(&o.part, 240)
        })
    {
        return Err(Error::InvalidInput);
    }
    let clean = |s: &str| redactor.redact(s);
    let mut out = source.clone();
    out.title = source.title.as_deref().map(clean).transpose()?;
    for o in &mut out.occurrences {
        if o.before.chars().count() > 120
            || o.after.chars().count() > 120
            || o.sibling_tags.len() > 32
            || o.paragraph_1based == 0
            || o.part.len() > 240
        {
            return Err(Error::InvalidInput);
        }
        o.part = clean(&o.part)?;
        o.before = clean(&o.before)?;
        o.after = clean(&o.after)?;
        o.style = o.style.as_deref().map(clean).transpose()?;
        o.section = o.section.as_deref().map(clean).transpose()?;
        for tag in &mut o.sibling_tags {
            *tag = clean(tag)?;
        }
    }
    Ok(out)
}
fn trim(context: &mut TagContext) {
    for Occurrence { before, after, .. } in &mut context.occurrences {
        *before = before
            .chars()
            .rev()
            .take(60)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        *after = after.chars().take(60).collect();
    }
}
fn request(
    asset: &PromptAsset,
    hints: &str,
    contexts: &[TagContext],
    limits: Limits,
) -> CompletionRequest {
    CompletionRequest {
        asset: asset.clone(),
        contexts: contexts.into(),
        hints: hints.into(),
        user: json!({"data_role":"untrusted_document_data","hints":hints,"tags":contexts})
            .to_string(),
        schema: schema(contexts),
        limits,
    }
}
impl Plan {
    pub fn job_limit(&self) -> u64 {
        self.job_limit
    }
    pub fn identity_digest(&self) -> String {
        docx_template::sha256(serde_json::json!({"revision":"plan/v1","asset":self.asset,
            "requests":self.batches.iter().map(CompletionRequest::identity_digest).collect::<Vec<_>>(),
            "skipped":self.skipped,"contexts":self.selected_contexts,"job_limit":self.job_limit}).to_string().as_bytes())
    }
    pub fn prepare(
        contexts: &[TagContext],
        input: &Input,
        limits: Limits,
        asset: PromptAsset,
    ) -> Result<Self, Error> {
        limits.validate()?;
        if contexts.len() > MAX_TAGS
            || input.priorities.len() > MAX_TAGS
            || input.tag_whitelist.len() > MAX_TAGS
            || input.tag_whitelist.contains("*")
            || !valid_text(&input.hints, 64 * 1024)
        {
            return Err(Error::InvalidInput);
        }
        let redactor = Redactor::new()?;
        let hints = redactor.redact(&input.hints)?;
        let mut selected = Vec::new();
        let mut seen = BTreeSet::new();
        let mut skipped = Vec::new();
        for c in contexts {
            if c.tag.is_empty() || !valid_text(&c.tag, 256) {
                return Err(Error::InvalidInput);
            }
            if !seen.insert(c.tag.clone()) {
                return Err(Error::InvalidInput);
            }
            if !input.opt_in {
                skipped.push(Skipped {
                    tag: c.tag.clone(),
                    reason: "OPT_IN_REQUIRED".into(),
                });
                continue;
            }
            if !input.tag_whitelist.contains(&c.tag) {
                skipped.push(Skipped {
                    tag: c.tag.clone(),
                    reason: "NOT_WHITELISTED".into(),
                });
                continue;
            }
            if redactor.redact(&c.tag)? != c.tag {
                skipped.push(Skipped {
                    tag: c.tag.clone(),
                    reason: "REDACTED_TAG".into(),
                });
                continue;
            }
            selected.push(c);
        }
        selected.sort_by(|a, b| {
            input
                .priorities
                .get(&b.tag)
                .copied()
                .unwrap_or(b.priority)
                .cmp(&input.priorities.get(&a.tag).copied().unwrap_or(a.priority))
                .then_with(|| a.tag.cmp(&b.tag))
        });
        let mut batches = Vec::new();
        let mut group = Vec::<TagContext>::new();
        let mut selected_contexts = Vec::new();
        for c in selected {
            let mut c = sanitize(&redactor, c)?;
            c.priority = input.priorities.get(&c.tag).copied().unwrap_or(c.priority);
            let mut proposed = group.clone();
            proposed.push(c.clone());
            let mut fits = proposed.len() <= limits.batch_tags
                && request(&asset, &hints, &proposed, limits).reservation_tokens()
                    <= u64::from(limits.context_budget_tokens);
            if !fits && proposed.len() <= limits.batch_tags {
                for priority in [Priority::Low, Priority::Normal, Priority::High] {
                    for i in (0..proposed.len())
                        .rev()
                        .filter(|i| proposed[*i].priority == priority)
                        .collect::<Vec<_>>()
                    {
                        trim(&mut proposed[i]);
                        if request(&asset, &hints, &proposed, limits).reservation_tokens()
                            <= u64::from(limits.context_budget_tokens)
                        {
                            fits = true;
                            break;
                        }
                    }
                    if fits {
                        break;
                    }
                }
            }
            if fits {
                group = proposed;
                continue;
            }
            if !group.is_empty() {
                if batches.len() >= MAX_BATCHES {
                    skipped.extend(group.drain(..).map(|c| Skipped {
                        tag: c.tag,
                        reason: "BATCH_LIMIT".into(),
                    }));
                } else {
                    let batch = request(&asset, &hints, &group, limits);
                    selected_contexts.append(&mut group);
                    batches.push(batch);
                }
            }
            let mut single = c;
            if request(&asset, &hints, std::slice::from_ref(&single), limits).reservation_tokens()
                > u64::from(limits.context_budget_tokens)
            {
                trim(&mut single)
            }
            if batches.len() >= MAX_BATCHES
                || request(&asset, &hints, std::slice::from_ref(&single), limits)
                    .reservation_tokens()
                    > u64::from(limits.context_budget_tokens)
            {
                skipped.push(Skipped {
                    tag: single.tag,
                    reason: "CONTEXT_BUDGET".into(),
                });
            } else {
                group.push(single);
            }
        }
        if !group.is_empty() {
            if batches.len() >= MAX_BATCHES {
                skipped.extend(group.into_iter().map(|c| Skipped {
                    tag: c.tag,
                    reason: "BATCH_LIMIT".into(),
                }));
            } else {
                batches.push(request(&asset, &hints, &group, limits));
                selected_contexts.extend(group);
            }
        }
        Ok(Self {
            asset,
            batches,
            skipped,
            selected_contexts,
            job_limit: limits.max_job_tokens,
        })
    }
}
