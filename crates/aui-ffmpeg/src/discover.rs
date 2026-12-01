//! Capability discovery: what the installed FFmpeg build can do.

use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FilterSummary {
    pub name: String,
    pub flags: String,
    /// Pad signature such as `V->V`, `A->A`, `VV->V`, `|->V`.
    pub io: String,
    pub description: String,
}

impl FilterSummary {
    pub fn is_simple(&self) -> bool {
        self.io == "V->V" || self.io == "A->A"
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct OptionConstant {
    pub name: String,
    pub value: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FilterOption {
    pub name: String,
    /// FFmpeg option type: int, float, double, boolean, string, color, duration, ...
    pub ty: String,
    pub description: String,
    pub min: Option<String>,
    pub max: Option<String>,
    pub default: Option<String>,
    pub constants: Vec<OptionConstant>,
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct FilterInfo {
    pub name: String,
    pub description: String,
    pub io: String,
    pub options: Vec<FilterOption>,
    pub timeline: bool,
}

/// Parses `ffmpeg -filters`.
pub fn parse_filter_list(text: &str) -> Vec<FilterSummary> {
    text.lines()
        .filter_map(|line| {
            let mut it = line.split_whitespace();
            let flags = it.next()?;
            let name = it.next()?;
            let io = it.next()?;
            let flag_like = (2..=3).contains(&flags.len()) && flags.chars().all(|c| "TSC.".contains(c));
            if !flag_like || !io.contains("->") {
                return None;
            }
            Some(FilterSummary {
                name: name.to_string(),
                flags: flags.to_string(),
                io: io.to_string(),
                description: it.collect::<Vec<_>>().join(" "),
            })
        })
        .collect()
}

/// Removes `(prefix ...)` from `desc` and returns its content.
fn take_paren(desc: &mut String, prefix: &str) -> Option<String> {
    let start = desc.rfind(prefix)?;
    let rest = &desc[start + prefix.len()..];
    // Find the closing parenthesis, honouring a quoted value.
    let end_rel = if let Some(stripped) = rest.strip_prefix('"') {
        stripped.find('"').and_then(|q| rest[q + 2..].find(')').map(|p| q + 2 + p))?
    } else {
        rest.find(')')?
    };
    let content = rest[..end_rel].trim().to_string();
    desc.replace_range(start..start + prefix.len() + end_rel + 1, "");
    *desc = desc.trim().to_string();
    Some(content)
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// Parses `ffmpeg -h filter=NAME`.
pub fn parse_filter_help(name: &str, text: &str) -> FilterInfo {
    let mut info = FilterInfo { name: name.to_string(), ..Default::default() };
    let mut in_options = false;
    let mut expect_description = false;
    let mut option_indent = 0;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("This filter has support for timeline") {
            info.timeline = true;
            continue;
        }
        if trimmed == format!("Filter {name}") {
            expect_description = true;
            continue;
        }
        if expect_description {
            info.description = trimmed.to_string();
            expect_description = false;
            continue;
        }
        if trimmed.ends_with("AVOptions:") {
            in_options = true;
            continue;
        }
        if !in_options {
            continue;
        }
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        if tokens.len() >= 2 && tokens[1].starts_with('<') && tokens[1].ends_with('>') {
            option_indent = indent(line);
            let ty = tokens[1].trim_matches(|c| c == '<' || c == '>').to_string();
            let mut description = tokens.iter().skip(3).copied().collect::<Vec<_>>().join(" ");
            let default = take_paren(&mut description, "(default ").map(|d| d.trim_matches('"').to_string());
            let range = take_paren(&mut description, "(from ");
            let (min, max) = range
                .and_then(|r| r.split_once(" to ").map(|(a, b)| (a.trim().to_string(), b.trim().to_string())))
                .map(|(a, b)| (Some(a), Some(b)))
                .unwrap_or((None, None));
            let opt = FilterOption {
                name: tokens[0].to_string(),
                ty,
                description,
                min,
                max,
                default,
                constants: Vec::new(),
                aliases: Vec::new(),
            };
            // `w` / `width` style aliases share type and description; keep the longer name.
            if let Some(prev) = info.options.last_mut() {
                if prev.ty == opt.ty && prev.description == opt.description && !opt.description.is_empty() {
                    if opt.name.len() > prev.name.len() {
                        let short = std::mem::replace(&mut prev.name, opt.name);
                        prev.aliases.push(short);
                    } else {
                        prev.aliases.push(opt.name);
                    }
                    continue;
                }
            }
            info.options.push(opt);
        } else if indent(line) > option_indent && tokens.len() >= 2 {
            if let Some(opt) = info.options.last_mut() {
                let description = tokens.iter().skip(3).copied().collect::<Vec<_>>().join(" ");
                opt.constants.push(OptionConstant {
                    name: tokens[0].to_string(),
                    value: tokens[1].to_string(),
                    description,
                });
            }
        }
    }
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "Filters:
  T.. = Timeline support
  .S. = Slice threading
  A = Audio input/output
  | = Source or sink filter
 TS aap               AA->A      Apply Affine Projection algorithm to first audio stream.
 .. acompressor       A->A       Audio compressor.
 TSC eq               V->V       Adjust brightness, contrast, gamma, and saturation.
 .. color             |->V       Provide an uniformly colored input.";

    const EQ: &str = "Filter eq
  Adjust brightness, contrast, gamma, and saturation.
    Inputs:
       #0: default (video)
    Outputs:
       #0: default (video)
eq AVOptions:
   contrast          <string>     ..FV.....T. set the contrast adjustment, negative values give a negative image (default \"1.0\")
   eval              <int>        ..FV....... specify when to evaluate expressions (from 0 to 1) (default init)
     init            0            ..FV....... eval expressions once during initialization
     frame           1            ..FV....... eval expressions per-frame
   w                 <string>     ..FV.....T. Output video width
   width             <string>     ..FV.....T. Output video width

This filter has support for timeline through the 'enable' option.
";

    #[test]
    fn list() {
        let f = parse_filter_list(LIST);
        assert_eq!(f.len(), 4);
        assert_eq!(f[2].name, "eq");
        assert_eq!(f[2].io, "V->V");
        assert!(f[1].is_simple());
        assert!(!f[3].is_simple());
    }

    #[test]
    fn help() {
        let info = parse_filter_help("eq", EQ);
        assert_eq!(info.description, "Adjust brightness, contrast, gamma, and saturation.");
        assert!(info.timeline);
        assert_eq!(info.options.len(), 3);
        let contrast = &info.options[0];
        assert_eq!(contrast.default.as_deref(), Some("1.0"));
        assert_eq!(contrast.description, "set the contrast adjustment, negative values give a negative image");
        let eval = &info.options[1];
        assert_eq!((eval.min.as_deref(), eval.max.as_deref()), (Some("0"), Some("1")));
        assert_eq!(eval.default.as_deref(), Some("init"));
        assert_eq!(eval.constants.len(), 2);
        assert_eq!(info.options[2].name, "width");
        assert_eq!(info.options[2].aliases, vec!["w"]);
    }
}
