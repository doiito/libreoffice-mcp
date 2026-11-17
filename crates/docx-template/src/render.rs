use crate::{Error, TemplateValue};

#[derive(Debug, Clone)]
pub(crate) struct Rendered {
    pub paragraphs: Vec<String>,
    pub drawing: Option<String>,
    pub inline: Option<std::sync::Arc<crate::run_format::Splice>>,
}
impl Rendered {
    pub fn text(value: impl Into<String>) -> Self {
        Self {
            paragraphs: vec![normalize(&value.into())],
            drawing: None,
            inline: None,
        }
    }
    pub fn visible(&self) -> String {
        self.paragraphs.join("\n")
    }
    pub fn bytes(&self) -> usize {
        self.paragraphs.iter().map(String::len).sum::<usize>()
            + self.drawing.as_ref().map_or(0, String::len)
            + self.inline.as_ref().map_or(0, |v| v.bytes())
    }
}

pub(crate) fn render(
    value: &TemplateValue,
    hint: Option<&str>,
    locale: &str,
) -> Result<Rendered, Error> {
    Ok(match value {
        TemplateValue::Text(v) if hint.is_none() => Rendered::text(v),
        TemplateValue::Text(v) => {
            let format = hint.unwrap_or_default();
            if format_number("1", Some(format), locale).is_ok() {
                Rendered::text(format_number(v, Some(format), locale)?)
            } else {
                Rendered::text(format_date(Date::parse(v)?, format, locale)?)
            }
        }
        TemplateValue::Choice(v) if hint.is_none() => Rendered::text(v),
        TemplateValue::Bool(v) if hint.is_none() => Rendered::text(v.to_string()),
        TemplateValue::TextLines(lines) | TemplateValue::List(lines) if hint.is_none() => {
            Rendered {
                paragraphs: if lines.is_empty() {
                    vec![String::new()]
                } else {
                    lines.iter().map(|s| normalize(s)).collect()
                },
                drawing: None,
                inline: None,
            }
        }
        TemplateValue::Date {
            value,
            format,
            locale: explicit,
        } => Rendered::text(format_date(
            Date::parse(value)?,
            hint.or(format.as_deref()).unwrap_or("yyyy-MM-dd"),
            explicit.as_deref().unwrap_or(locale),
        )?),
        TemplateValue::Number {
            value,
            format,
            locale: explicit,
        } => Rendered::text(format_number(
            &value.lexeme(),
            hint.or(format.as_deref()),
            explicit.as_deref().unwrap_or(locale),
        )?),
        _ => {
            return Err(Error::Value(
                "format hint is incompatible with this value type".into(),
            ));
        }
    })
}

fn normalize(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn failure(message: &str) -> Error {
    Error::Value(message.into())
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Date {
    pub year: u32,
    pub month: u32,
    pub day: u32,
}
impl Date {
    pub fn parse(value: &str) -> Result<Self, Error> {
        if value.len() != 10
            || value.as_bytes()[4] != b'-'
            || value.as_bytes()[7] != b'-'
            || !value
                .bytes()
                .enumerate()
                .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
        {
            return Err(failure("date must be yyyy-MM-dd"));
        }
        let year = value[..4]
            .parse::<u32>()
            .map_err(|_| failure("invalid year"))?;
        let month = value[5..7]
            .parse::<u32>()
            .map_err(|_| failure("invalid month"))?;
        let day = value[8..]
            .parse::<u32>()
            .map_err(|_| failure("invalid day"))?;
        let leap =
            year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
        let max_day = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if leap => 29,
            2 => 28,
            _ => 0,
        };
        if year == 0 || day == 0 || day > max_day {
            return Err(failure("invalid Gregorian date"));
        }
        Ok(Self { year, month, day })
    }
    pub fn iso(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
    fn weekday(self) -> usize {
        let offsets = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
        let year = self.year - u32::from(self.month < 3);
        ((year + year / 4 - year / 100 + year / 400 + offsets[self.month as usize - 1] + self.day)
            % 7) as usize
    }
}

fn language(locale: &str) -> Result<&str, Error> {
    match locale {
        "en" | "en-US" | "en-GB" => Ok("en"),
        "zh" | "zh-CN" | "zh-TW" | "zh-HK" => Ok("zh"),
        "de" | "de-DE" => Ok("de"),
        "fr" | "fr-FR" => Ok("fr"),
        _ => Err(failure("unsupported rendering locale")),
    }
}

pub(crate) fn format_date(date: Date, format: &str, locale: &str) -> Result<String, Error> {
    if format.is_empty() || format.len() > 256 {
        return Err(failure("invalid date format length"));
    }
    let lang = language(locale)?;
    let months = match lang {
        "zh" => [
            "一月",
            "二月",
            "三月",
            "四月",
            "五月",
            "六月",
            "七月",
            "八月",
            "九月",
            "十月",
            "十一月",
            "十二月",
        ],
        "de" => [
            "Januar",
            "Februar",
            "März",
            "April",
            "Mai",
            "Juni",
            "Juli",
            "August",
            "September",
            "Oktober",
            "November",
            "Dezember",
        ],
        "fr" => [
            "janvier",
            "février",
            "mars",
            "avril",
            "mai",
            "juin",
            "juillet",
            "août",
            "septembre",
            "octobre",
            "novembre",
            "décembre",
        ],
        _ => [
            "January",
            "February",
            "March",
            "April",
            "May",
            "June",
            "July",
            "August",
            "September",
            "October",
            "November",
            "December",
        ],
    };
    // Fixed Gregorian format-name snapshot, not a truncation of full month/day names.
    // Unicode CLDR source URLs and observation date are recorded in the B2 delivery record.
    let months_short = match lang {
        "zh" => [
            "1月", "2月", "3月", "4月", "5月", "6月", "7月", "8月", "9月", "10月", "11月", "12月",
        ],
        "de" => [
            "Jan.", "Feb.", "März", "Apr.", "Mai", "Juni", "Juli", "Aug.", "Sept.", "Okt.", "Nov.",
            "Dez.",
        ],
        "fr" => [
            "janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.",
            "nov.", "déc.",
        ],
        _ => [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ],
    };
    let weekdays_short = match lang {
        "zh" => ["周日", "周一", "周二", "周三", "周四", "周五", "周六"],
        "de" => ["So.", "Mo.", "Di.", "Mi.", "Do.", "Fr.", "Sa."],
        "fr" => ["dim.", "lun.", "mar.", "mer.", "jeu.", "ven.", "sam."],
        _ => ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"],
    };
    let weekdays = match lang {
        "zh" => [
            "星期日",
            "星期一",
            "星期二",
            "星期三",
            "星期四",
            "星期五",
            "星期六",
        ],
        "de" => [
            "Sonntag",
            "Montag",
            "Dienstag",
            "Mittwoch",
            "Donnerstag",
            "Freitag",
            "Samstag",
        ],
        "fr" => [
            "dimanche", "lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi",
        ],
        _ => [
            "Sunday",
            "Monday",
            "Tuesday",
            "Wednesday",
            "Thursday",
            "Friday",
            "Saturday",
        ],
    };
    let mut output = String::new();
    let mut chars = format.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' || c == '"' {
            let mut closed = false;
            for literal in chars.by_ref() {
                if literal == c {
                    closed = true;
                    break;
                }
                output.push(literal);
            }
            if !closed {
                return Err(failure("unclosed literal in date format"));
            }
        } else if c == '\\' {
            output.push(
                chars
                    .next()
                    .ok_or_else(|| failure("unclosed date escape"))?,
            );
        } else if matches!(c, 'y' | 'M' | 'd') {
            let mut count = 1;
            while chars.peek() == Some(&c) {
                chars.next();
                count += 1;
            }
            let value = match (c, count) {
                ('y', 4) => format!("{:04}", date.year),
                ('y', 2) => format!("{:02}", date.year % 100),
                ('M', 1) => date.month.to_string(),
                ('M', 2) => format!("{:02}", date.month),
                ('M', 3) => months_short[date.month as usize - 1].into(),
                ('M', 4) => months[date.month as usize - 1].into(),
                ('d', 1) => date.day.to_string(),
                ('d', 2) => format!("{:02}", date.day),
                ('d', 3) => weekdays_short[date.weekday()].into(),
                ('d', 4) => weekdays[date.weekday()].into(),
                _ => return Err(failure("unsupported date format token")),
            };
            output.push_str(&value);
        } else if c.is_ascii_alphabetic() {
            return Err(failure("unsupported date format token"));
        } else {
            output.push(c);
        }
    }
    crate::xml::validate_value(&output)?;
    Ok(output)
}

struct Decimal {
    digits: String,
    scale: i32,
    negative: bool,
}
impl Decimal {
    fn parse(value: &str) -> Result<Self, Error> {
        if value.is_empty() || value.len() > 4096 {
            return Err(failure("invalid decimal length"));
        }
        let (negative, body) = if let Some(v) = value.strip_prefix('-') {
            (true, v)
        } else {
            (false, value)
        };
        let mut exponent_parts = body.split(['e', 'E']);
        let mantissa = exponent_parts.next().unwrap_or_default();
        let exponent = exponent_parts
            .next()
            .map(|s| {
                s.parse::<i32>()
                    .map_err(|_| failure("invalid decimal exponent"))
            })
            .transpose()?
            .unwrap_or(0);
        if exponent_parts.next().is_some() || exponent.unsigned_abs() > 1024 {
            return Err(failure("decimal exponent exceeds limit"));
        }
        let mut fraction_parts = mantissa.split('.');
        let integer = fraction_parts.next().unwrap_or_default();
        let fraction = fraction_parts.next();
        if fraction_parts.next().is_some()
            || integer.is_empty()
            || !integer.bytes().all(|b| b.is_ascii_digit())
            || fraction.is_some_and(|s| s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(failure("invalid exact decimal"));
        }
        let digits = format!("{integer}{}", fraction.unwrap_or_default());
        let digits = digits.trim_start_matches('0').to_owned();
        let zero = digits.is_empty();
        Ok(Self {
            digits: if zero { "0".into() } else { digits },
            scale: fraction.unwrap_or_default().len() as i32 - exponent,
            negative: negative && !zero,
        })
    }
    fn plain(&self) -> String {
        if self.scale <= 0 {
            format!("{}{}", self.digits, "0".repeat((-self.scale) as usize))
        } else if self.scale as usize >= self.digits.len() {
            format!(
                "0.{}{}",
                "0".repeat(self.scale as usize - self.digits.len()),
                self.digits
            )
        } else {
            let position = self.digits.len() - self.scale as usize;
            format!("{}.{}", &self.digits[..position], &self.digits[position..])
        }
    }
    fn rounded(&self, places: usize) -> (String, String) {
        let mut digits = self.digits.clone();
        let shift = self.scale - places as i32;
        if shift <= 0 {
            digits.push_str(&"0".repeat((-shift) as usize));
        } else {
            let keep = digits.len().saturating_sub(shift as usize);
            let round_up = shift as usize <= digits.len() && digits.as_bytes()[keep] >= b'5';
            digits.truncate(keep);
            if digits.is_empty() {
                digits.push('0');
            }
            if round_up {
                let mut bytes = digits.into_bytes();
                let mut carry = true;
                for n in bytes.iter_mut().rev() {
                    if *n == b'9' {
                        *n = b'0';
                    } else {
                        *n += 1;
                        carry = false;
                        break;
                    }
                }
                if carry {
                    bytes.insert(0, b'1');
                }
                digits = String::from_utf8(bytes).expect("decimal ASCII");
            }
        }
        if digits.len() <= places {
            digits = format!("{}{}", "0".repeat(places + 1 - digits.len()), digits);
        }
        let end = digits.len() - places;
        (digits[..end].into(), digits[end..].into())
    }
}

struct NumberPattern {
    prefix: String,
    suffix: String,
    grouped: bool,
    min_integer: usize,
    min_fraction: usize,
    max_fraction: usize,
    percent: bool,
    explicit_negative: bool,
}
fn unquote(value: &str) -> Result<String, Error> {
    let mut out = String::new();
    let mut quote = None;
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            } else {
                out.push(c);
            }
        } else if c == '\'' || c == '"' {
            quote = Some(c);
        } else if c == '\\' {
            out.push(
                chars
                    .next()
                    .ok_or_else(|| failure("number format escape"))?,
            );
        } else if c.is_ascii_alphabetic() || matches!(c, '#' | '0' | ';') {
            return Err(failure("unsupported number format literal"));
        } else {
            out.push(c);
        }
    }
    if quote.is_some() {
        return Err(failure("number format quote"));
    }
    Ok(out)
}
fn numeric_pattern(format: &str) -> Result<NumberPattern, Error> {
    if format.is_empty() || format.len() > 256 {
        return Err(failure("invalid number format length"));
    }
    let mut quote = None;
    let mut escaped = false;
    let mut positions = Vec::new();
    let mut percents = 0;
    for (i, c) in format.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if c == '\\' && quote.is_none() {
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
        } else if c == '\'' || c == '"' {
            quote = Some(c);
        } else if c == '0' || c == '#' {
            positions.push(i);
        } else if c == '%' {
            percents += 1;
        }
    }
    let start = *positions
        .first()
        .ok_or_else(|| failure("missing numeric pattern"))?;
    let end = positions.last().copied().unwrap_or(start) + 1;
    let core = &format[start..end];
    let pieces: Vec<_> = core.split('.').collect();
    if pieces.len() > 2 {
        return Err(failure("invalid numeric decimal pattern"));
    }
    let integer = pieces[0];
    let (grouped, zeros) = if let Some(v) = integer.strip_prefix("#,##") {
        (true, v)
    } else {
        (false, integer)
    };
    if zeros.is_empty() || !zeros.bytes().all(|b| b == b'0') {
        return Err(failure("unsupported integer format pattern"));
    }
    let fraction = pieces.get(1).copied().unwrap_or("");
    if (pieces.len() == 2 && fraction.is_empty())
        || fraction.len() > 18
        || !fraction.bytes().all(|b| matches!(b, b'0' | b'#'))
        || fraction.contains("#0")
    {
        return Err(failure("unsupported fraction format pattern"));
    }
    let prefix = unquote(&format[..start])?;
    let suffix = unquote(&format[end..])?;
    if percents > 1 {
        return Err(failure("multiple percentage scalings"));
    }
    Ok(NumberPattern {
        prefix,
        suffix,
        grouped,
        min_integer: zeros.len(),
        min_fraction: fraction.bytes().filter(|b| *b == b'0').count(),
        max_fraction: fraction.len(),
        percent: percents == 1,
        explicit_negative: false,
    })
}

pub(crate) fn format_number(
    value: &str,
    format: Option<&str>,
    locale: &str,
) -> Result<String, Error> {
    let mut decimal = Decimal::parse(value)?;
    let lang = language(locale)?;
    let (decimal_symbol, group) = match lang {
        "de" => (',', '.'),
        "fr" => (',', '\u{202f}'),
        _ => ('.', ','),
    };
    let Some(format) = format else {
        let plain = decimal.plain().replace('.', &decimal_symbol.to_string());
        return Ok(format!(
            "{}{plain}",
            if decimal.negative { "-" } else { "" }
        ));
    };
    if format.len() > 256 {
        return Err(failure("invalid number format length"));
    }
    // A semicolon separates positive/negative patterns only outside quoted literals.
    let mut quote = None;
    let mut escaped = false;
    let mut sections = vec![0];
    for (i, c) in format.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if c == '\\' && quote.is_none() {
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
        } else if c == '\'' || c == '"' {
            quote = Some(c);
        } else if c == ';' {
            sections.push(i + 1);
        }
    }
    if sections.len() > 2 {
        return Err(failure("unsupported number format sections"));
    }
    let split = sections.get(1).copied();
    if let Some(position) = split {
        numeric_pattern(&format[..position - 1])?;
        numeric_pattern(&format[position..])?;
    }
    let chosen = if decimal.negative {
        split.map(|s| &format[s..]).unwrap_or(format)
    } else {
        split.map(|s| &format[..s - 1]).unwrap_or(format)
    };
    let mut pattern = numeric_pattern(chosen)?;
    pattern.explicit_negative = decimal.negative && split.is_some();
    if pattern.percent {
        decimal.scale -= 2;
    }
    let (mut integer, mut fraction) = decimal.rounded(pattern.max_fraction);
    while fraction.len() > pattern.min_fraction && fraction.ends_with('0') {
        fraction.pop();
    }
    if integer.len() < pattern.min_integer {
        integer = format!(
            "{}{}",
            "0".repeat(pattern.min_integer - integer.len()),
            integer
        );
    }
    if pattern.grouped {
        let mut grouped = String::new();
        let count = integer.len();
        for (i, c) in integer.chars().enumerate() {
            if i > 0 && (count - i).is_multiple_of(3) {
                grouped.push(group);
            }
            grouped.push(c);
        }
        integer = grouped;
    }
    let number = if fraction.is_empty() {
        integer
    } else {
        format!("{integer}{decimal_symbol}{fraction}")
    };
    let sign = if decimal.negative && !pattern.explicit_negative {
        "-"
    } else {
        ""
    };
    let out = format!("{sign}{}{number}{}", pattern.prefix, pattern.suffix);
    crate::xml::validate_value(&out)?;
    Ok(out)
}

pub(crate) fn valid_hint(format: &str) -> bool {
    format_number("1", Some(format), "en-US").is_ok()
        || format_date(
            Date {
                year: 2026,
                month: 10,
                day: 29,
            },
            format,
            "en-US",
        )
        .is_ok()
}
