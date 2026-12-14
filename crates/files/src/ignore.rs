use crate::TEMP_PREFIX;
use anyhow::Result;
use globset::{Glob, GlobSet, GlobSetBuilder};

pub const DEFAULT_EXCLUSIONS: &[&str] = &[".git", "target", "node_modules", ".duplex-*", "*.part"];

#[derive(Clone, Debug)]
pub struct IgnoreRules {
    raw: Vec<String>,
    rules: Vec<Rule>,
}

#[derive(Clone, Debug)]
struct Rule {
    negated: bool,
    dir_only: bool,
    matcher: GlobSet,
}

impl Default for IgnoreRules {
    fn default() -> Self {
        let patterns: Vec<String> = DEFAULT_EXCLUSIONS.iter().map(|s| (*s).to_owned()).collect();
        Self::new(&patterns).expect("default exclusion patterns are valid")
    }
}

impl IgnoreRules {
    pub fn new(patterns: &[String]) -> Result<Self> {
        let mut rules = Vec::with_capacity(patterns.len());
        let mut raw = Vec::with_capacity(patterns.len());
        for entry in patterns {
            let trimmed = entry.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            raw.push(trimmed.to_owned());
            let (negated, pat) = match trimmed.strip_prefix('!') {
                Some(rest) => (true, rest.trim()),
                None => (false, trimmed),
            };
            if pat.is_empty() {
                continue;
            }
            let dir_only = pat.ends_with('/');
            let pat = pat.trim_end_matches('/').trim_start_matches('/');
            if pat.is_empty() {
                continue;
            }
            let mut builder = GlobSetBuilder::new();
            if pat.contains('/') {
                builder.add(Glob::new(pat)?);
                builder.add(Glob::new(&format!("{pat}/**"))?);
            } else {
                builder.add(Glob::new(pat)?);
                builder.add(Glob::new(&format!("**/{pat}"))?);
                builder.add(Glob::new(&format!("{pat}/**"))?);
                builder.add(Glob::new(&format!("**/{pat}/**"))?);
            }
            rules.push(Rule {
                negated,
                dir_only,
                matcher: builder.build()?,
            });
        }
        Ok(Self { raw, rules })
    }

    pub fn from_csv(input: &str) -> Result<Self> {
        let patterns: Vec<String> = input
            .split([',', '\n', ';'])
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        if patterns.is_empty() {
            Ok(Self::default())
        } else {
            Self::new(&patterns)
        }
    }

    pub fn patterns(&self) -> &[String] {
        &self.raw
    }

    pub fn is_excluded(&self, rel_path: &str, is_dir: bool) -> bool {
        let normalized = rel_path.trim_start_matches('/');
        if normalized.is_empty() {
            return false;
        }
        // Projects can replace every pattern, so this cannot be one of them.
        if !is_dir && is_temp(normalized) {
            return true;
        }
        let mut excluded = false;
        for rule in &self.rules {
            if rule.dir_only && !is_dir {
                // Still exclude files nested inside a dir-only rule like `build/`
                let matched = rule.matcher.is_match(normalized)
                    && normalized.contains('/');
                if matched {
                    excluded = !rule.negated;
                }
                continue;
            }
            if rule.matcher.is_match(normalized) {
                excluded = !rule.negated;
            }
        }
        excluded
    }
}

fn is_temp(path: &str) -> bool {
    path.rsplit('/')
        .next()
        .is_some_and(|name| name.starts_with(TEMP_PREFIX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_being_written_are_excluded_whatever_the_patterns_say() -> Result<()> {
        let temp = format!("{TEMP_PREFIX}a1B2c3");
        for patterns in [vec![], vec!["*.log".into()], vec!["!.duplex-*".into()]] {
            let rules = IgnoreRules::new(&patterns)?;
            assert!(rules.is_excluded(&temp, false), "{patterns:?}");
            assert!(rules.is_excluded(&format!("src/deep/{temp}"), false));
            // Only that exact name, so nothing of the user's disappears with it.
            for kept in [".tmpA1b2c3", "notes.tmp", "src/duplex-tmp-a.rs", ".duplex-notes"] {
                assert!(!rules.is_excluded(kept, false), "{kept}");
            }
        }
        Ok(())
    }

    #[test]
    fn matches_default_and_custom_exclusions_with_negation() -> Result<()> {
        let rules = IgnoreRules::new(&[
            ".git".into(),
            "target/".into(),
            "*.log".into(),
            "!important.log".into(),
            "dist/cache".into(),
        ])?;
        assert!(rules.is_excluded(".git", true));
        assert!(rules.is_excluded(".git/config", false));
        assert!(rules.is_excluded("target", true));
        assert!(rules.is_excluded("target/debug/app.exe", false));
        assert!(rules.is_excluded("logs/error.log", false));
        assert!(!rules.is_excluded("important.log", false));
        assert!(rules.is_excluded("dist/cache/a.bin", false));
        assert!(!rules.is_excluded("src/main.rs", false));
        Ok(())
    }
}
