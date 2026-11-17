use crate::{Error, Grade, ModelOutput, Redactor, Suggestion, TagContext};
use regex::{Regex, RegexBuilder};
use unicode_normalization::UnicodeNormalization;

const MANDATORY: &str = "金额|价|费|总计|数量|日期|签署|签名|盖章|身份证|税号|账号|许可证|证书编号|甲方|乙方|受让方|amount|price|fee|total|quantity|date|signature|signing|seal|identity|tax|account|license|certificate|party|transferee|id_number|bank";
pub(crate) fn normalized(input: &str) -> String {
    input.nfkc().filter(|c|!matches!(c,'\u{ad}'|'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}')).flat_map(char::to_lowercase).collect()
}
pub struct RiskPolicy {
    patterns: Vec<Regex>,
}
impl RiskPolicy {
    pub fn new(extra: &[String]) -> Result<Self, Error> {
        if extra.len() > 64 || extra.iter().any(|s| s.len() > 1024) {
            return Err(Error::InvalidPolicy);
        }
        let mut patterns = vec![MANDATORY.to_owned()];
        patterns.extend(extra.iter().cloned());
        Ok(Self {
            patterns: patterns
                .iter()
                .map(|s| {
                    RegexBuilder::new(s)
                        .case_insensitive(true)
                        .size_limit(1024 * 1024)
                        .build()
                        .map_err(|_| Error::InvalidPolicy)
                })
                .collect::<Result<_, _>>()?,
        })
    }
    pub fn high_risk(&self, tag: &str) -> bool {
        if tag.len() > 256 {
            return true;
        }
        let text = normalized(tag);
        self.patterns
            .iter()
            .any(|p| p.is_match(&text) || p.is_match(tag))
    }
}
pub struct Policy {
    redactor: Redactor,
    pub risk: RiskPolicy,
    pub allow_assumed: bool,
}
impl Policy {
    pub fn identity_digest(&self) -> String {
        docx_template::sha256(serde_json::json!({"policy":crate::POLICY_REVISION,"redaction":crate::REDACTION_REVISION,
            "patterns":self.risk.patterns.iter().map(Regex::as_str).collect::<Vec<_>>(),"allow_assumed":self.allow_assumed}).to_string().as_bytes())
    }
    pub fn evaluate_response(
        &self,
        request: &crate::plan::CompletionRequest,
        response: &str,
    ) -> Result<Vec<Suggestion>, Error> {
        let output = crate::parse_output(response.as_bytes(), &request.requested_tags())?;
        Ok(request
            .contexts()
            .iter()
            .map(|c| self.evaluate(c, &request.hints, &output))
            .collect())
    }
    pub fn new(extra: &[String], allow_assumed: bool) -> Result<Self, Error> {
        Ok(Self {
            redactor: Redactor::new()?,
            risk: RiskPolicy::new(extra)?,
            allow_assumed,
        })
    }
    fn evaluate(&self, context: &TagContext, hints: &str, output: &ModelOutput) -> Suggestion {
        let high_risk = self.risk.high_risk(&context.tag);
        let value = output.values.get(&context.tag).filter(|v| {
            !v.is_empty()
                && !Redactor::contains_marker(v)
                && self.redactor.redact(v).is_ok_and(|text| text == **v)
        });
        let evidence = output.evidence.get(&context.tag).filter(|v| !v.is_empty());
        let quoted = evidence.is_some_and(|e| {
            hints.contains(e)
                || context
                    .occurrences
                    .iter()
                    .any(|o| o.before.contains(e) || o.after.contains(e))
        });
        let mut candidates = bindings(&context.tag, hints, true);
        for o in &context.occurrences {
            candidates.extend(bindings(&context.tag, &o.before, false));
            candidates.extend(bindings(&context.tag, &o.after, false));
        }
        let conflict = value.is_some_and(|v| candidates.iter().any(|c| c != v));
        let associated = match (value, evidence) {
            (Some(v), Some(e)) => {
                quoted
                    && !conflict
                    && !candidates.is_empty()
                    && bindings(&context.tag, e, true).iter().any(|c| c == v)
            }
            _ => false,
        };
        let grade = if output.uncertain.contains(&context.tag) || value.is_none() || conflict {
            Grade::Uncertain
        } else if associated {
            Grade::ContextHit
        } else {
            Grade::Assumed
        };
        let automatic_eligible = !high_risk
            && context.automatic_text_eligible
            && (grade == Grade::ContextHit || grade == Grade::Assumed && self.allow_assumed);
        Suggestion {
            tag: context.tag.clone(),
            value: value.cloned(),
            evidence: evidence.cloned(),
            grade,
            high_risk,
            confirmation_required: !automatic_eligible,
            automatic_eligible,
            reason: if conflict {
                "CONFLICTING_CONTEXT"
            } else if high_risk {
                "HIGH_RISK_CONFIRMATION"
            } else if !context.automatic_text_eligible {
                "STRUCTURED_TARGET_CONFIRMATION"
            } else if grade == Grade::Uncertain {
                "UNCERTAIN"
            } else if associated {
                "VERIFIED_BINDING"
            } else {
                "UNVERIFIED_EVIDENCE"
            }
            .into(),
        }
    }
}
fn bindings(tag: &str, source: &str, allow_eos: bool) -> Vec<String> {
    if tag.len() > 256 {
        return Vec::new();
    }
    let mut aliases = vec![tag.to_string()];
    for suffix in ["名称", "姓名", "名字", "_name", "name", "Name"] {
        if let Some(short) = tag.strip_suffix(suffix)
            && !short.is_empty()
        {
            aliases.push(short.into());
        }
    }
    let mut values = Vec::new();
    for name in aliases {
        let pattern = format!(
            r#"(?:^|[\s;；。，,:：]){}\s*[:=：为是]\s*"#,
            regex::escape(&name)
        );
        let Ok(re) = RegexBuilder::new(&pattern)
            .case_insensitive(true)
            .size_limit(1024 * 1024)
            .build()
        else {
            continue;
        };
        for found in re.find_iter(source) {
            let tail = &source[found.end()..];
            let (value, complete) =
                if let Some(first @ ('"' | '\'' | '“' | '‘')) = tail.chars().next() {
                    let close = match first {
                        '“' => '”',
                        '‘' => '’',
                        other => other,
                    };
                    let rest = &tail[first.len_utf8()..];
                    match rest.find(close) {
                        Some(end) => (&rest[..end], true),
                        None => (rest, false),
                    }
                } else {
                    match tail.find(['\n', '\r', ';', '；', '。', ',', '，']) {
                        Some(end) => (&tail[..end], true),
                        None => (tail, allow_eos),
                    }
                };
            let value = value.trim();
            if complete && !value.is_empty() && value.len() <= crate::MAX_VALUE_BYTES {
                values.push(value.into());
            }
        }
    }
    values
}
