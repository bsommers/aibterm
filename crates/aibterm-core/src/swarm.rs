//! Zero-dependency `swarm.toml` specification parser and expander.

use crate::command::{AgentRestartPolicy, HarnessKind};
use crate::error::{AibError, AibResult};
use crate::layout::AutoLayoutMode;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const MAX_SWARM_AGENTS: usize = 64;

fn default_swarm_name() -> String {
    "swarm".to_string()
}

fn default_stagger_ms() -> u64 {
    250
}

fn default_count() -> usize {
    1
}

fn default_shell_harness() -> HarnessKind {
    HarnessKind::Shell
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SwarmAgentSpec {
    pub id: String,
    #[serde(default = "default_shell_harness")]
    pub harness: HarnessKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cols: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<u16>,
    #[serde(default)]
    pub restart_policy: AgentRestartPolicy,
    #[serde(default = "default_count")]
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SwarmSpec {
    #[serde(default = "default_swarm_name")]
    pub name: String,
    #[serde(default = "default_stagger_ms")]
    pub stagger_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<AutoLayoutMode>,
    #[serde(default)]
    pub agents: Vec<SwarmAgentSpec>,
}

impl Default for SwarmSpec {
    fn default() -> Self {
        Self {
            name: default_swarm_name(),
            stagger_ms: default_stagger_ms(),
            layout: None,
            agents: Vec::new(),
        }
    }
}

#[derive(Debug, Default)]
struct RawAgent {
    id: Option<String>,
    harness: Option<HarnessKind>,
    role: Option<String>,
    group: Option<String>,
    parent: Option<String>,
    cwd: Option<String>,
    args: Vec<String>,
    env: Vec<(String, String)>,
    cols: Option<u16>,
    rows: Option<u16>,
    restart_policy: Option<AgentRestartPolicy>,
    count: Option<usize>,
}

impl RawAgent {
    fn finish(self, line_no: usize) -> AibResult<SwarmAgentSpec> {
        let id = self
            .id
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| AibError::msg(format!("swarm.toml line {line_no}: agent missing id")))?;
        Ok(SwarmAgentSpec {
            id,
            harness: self.harness.unwrap_or(HarnessKind::Shell),
            role: self.role,
            group: self.group,
            parent: self.parent,
            cwd: self.cwd,
            args: self.args,
            env: self.env,
            cols: self.cols,
            rows: self.rows,
            restart_policy: self.restart_policy.unwrap_or_default(),
            count: self.count.unwrap_or(1),
        })
    }
}

enum Section {
    Root,
    Swarm,
    Agent,
}

impl SwarmSpec {
    /// Parse a subset of TOML covering `[swarm]` and `[[agents]]`.
    pub fn from_toml_str(input: &str) -> AibResult<Self> {
        let mut spec = Self::default();
        let mut section = Section::Root;
        let mut current: Option<(RawAgent, usize)> = None;
        // Keys already set in the swarm table and in the current agent table.
        let mut swarm_keys = HashSet::new();
        let mut agent_keys = HashSet::new();

        for (idx, raw_line) in input.lines().enumerate() {
            let line_no = idx + 1;
            let line = strip_toml_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }
            if line == "[swarm]" {
                if let Some((agent, start_line)) = current.take() {
                    spec.agents.push(agent.finish(start_line)?);
                }
                section = Section::Swarm;
                continue;
            }
            if line == "[[agents]]" {
                if let Some((agent, start_line)) = current.take() {
                    spec.agents.push(agent.finish(start_line)?);
                }
                current = Some((RawAgent::default(), line_no));
                agent_keys.clear();
                section = Section::Agent;
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                return Err(AibError::msg(format!(
                    "swarm.toml line {line_no}: unsupported section (only `[swarm]` and \
                     `[[agents]]` are read, each on a line of its own)"
                )));
            }

            let Some((key, val)) = line.split_once('=') else {
                return Err(AibError::msg(format!(
                    "swarm.toml line {line_no}: expected `key = value`"
                )));
            };
            let key = key.trim();
            let val = val.trim();

            let seen = match section {
                Section::Agent => &mut agent_keys,
                Section::Root | Section::Swarm => &mut swarm_keys,
            };
            if !seen.insert(key) {
                return Err(AibError::msg(format!(
                    "swarm.toml line {line_no}: duplicate key `{key}`"
                )));
            }

            match section {
                Section::Root | Section::Swarm => match key {
                    "name" => spec.name = parse_toml_string(val, line_no)?,
                    "stagger_ms" => spec.stagger_ms = parse_toml_u64(val, line_no)?,
                    "layout" => {
                        let s = parse_toml_string(val, line_no)?;
                        spec.layout = Some(AutoLayoutMode::parse(&s).map_err(|e| {
                            AibError::msg(format!("swarm.toml line {line_no}: {e}"))
                        })?);
                    }
                    other => {
                        return Err(AibError::msg(format!(
                            "swarm.toml line {line_no}: unknown [swarm] key `{other}`"
                        )));
                    }
                },
                Section::Agent => {
                    let Some((ref mut agent, _)) = current else {
                        unreachable!();
                    };
                    match key {
                        "id" => agent.id = Some(parse_toml_string(val, line_no)?),
                        "harness" => {
                            let s = parse_toml_string(val, line_no)?;
                            agent.harness = Some(HarnessKind::parse_name(&s).map_err(|e| {
                                AibError::msg(format!("swarm.toml line {line_no}: {e}"))
                            })?);
                        }
                        "role" => agent.role = Some(parse_toml_string(val, line_no)?),
                        "group" => agent.group = Some(parse_toml_string(val, line_no)?),
                        "parent" => agent.parent = Some(parse_toml_string(val, line_no)?),
                        "cwd" => agent.cwd = Some(parse_toml_string(val, line_no)?),
                        "args" => agent.args = parse_toml_string_array(val, line_no)?,
                        "env" => {
                            let items = parse_toml_string_array(val, line_no)?;
                            for item in items {
                                let Some((k, v)) = item.split_once('=') else {
                                    return Err(AibError::msg(format!(
                                        "swarm.toml line {line_no}: an env entry must be `KEY=VALUE`"
                                    )));
                                };
                                agent.env.push((k.to_string(), v.to_string()));
                            }
                        }
                        "cols" => {
                            let n = parse_toml_u64(val, line_no)?;
                            agent.cols = Some(u16::try_from(n).map_err(|_| {
                                AibError::msg(format!(
                                    "swarm.toml line {line_no}: cols out of range"
                                ))
                            })?);
                        }
                        "rows" => {
                            let n = parse_toml_u64(val, line_no)?;
                            agent.rows = Some(u16::try_from(n).map_err(|_| {
                                AibError::msg(format!(
                                    "swarm.toml line {line_no}: rows out of range"
                                ))
                            })?);
                        }
                        "restart_policy" => {
                            let s = parse_toml_string(val, line_no)?;
                            agent.restart_policy =
                                Some(AgentRestartPolicy::parse(&s).map_err(|e| {
                                    AibError::msg(format!("swarm.toml line {line_no}: {e}"))
                                })?);
                        }
                        "count" => {
                            let n = parse_toml_u64(val, line_no)?;
                            if n == 0 {
                                return Err(AibError::msg(format!(
                                    "swarm.toml line {line_no}: count must be >= 1"
                                )));
                            }
                            agent.count = Some(n as usize);
                        }
                        other => {
                            return Err(AibError::msg(format!(
                                "swarm.toml line {line_no}: unknown [[agents]] key `{other}`"
                            )));
                        }
                    }
                }
            }
        }

        if let Some((agent, start_line)) = current {
            spec.agents.push(agent.finish(start_line)?);
        }

        Ok(spec)
    }

    /// Expand `count > 1` agent entries into `<id>-1`..`<id>-<count>`. Refuses an
    /// empty swarm, a zero count, repeated ids and more than `MAX_SWARM_AGENTS`.
    pub fn expand_agents(&self) -> AibResult<Vec<SwarmAgentSpec>> {
        if self.agents.is_empty() {
            return Err(AibError::msg("swarm has no agents"));
        }
        let mut out = Vec::new();
        let mut ids = HashSet::new();
        for agent in &self.agents {
            if agent.id.trim().is_empty() {
                return Err(AibError::msg("swarm agent id must not be empty"));
            }
            let count = agent.count;
            if count == 0 {
                return Err(AibError::msg(format!(
                    "swarm agent `{}`: count must be >= 1",
                    agent.id
                )));
            }
            if out.len().saturating_add(count) > MAX_SWARM_AGENTS {
                return Err(AibError::msg(format!(
                    "swarm exceeds maximum of {MAX_SWARM_AGENTS} agents"
                )));
            }
            for i in 1..=count {
                let mut cloned = agent.clone();
                if count > 1 {
                    cloned.id = format!("{}-{i}", agent.id);
                }
                if cloned.group.is_none() {
                    cloned.group = Some(self.name.clone());
                }
                cloned.count = 1;
                if !ids.insert(cloned.id.clone()) {
                    return Err(AibError::msg(format!(
                        "duplicate swarm agent id `{}`",
                        cloned.id
                    )));
                }
                out.push(cloned);
            }
        }
        Ok(out)
    }
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (i, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            match ch {
                '\\' => escaped = true,
                '"' => in_double = false,
                _ => {}
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '#' => return &line[..i],
                _ => {}
            }
        }
    }
    line
}

fn parse_toml_string(val: &str, line_no: usize) -> AibResult<String> {
    if let Some(inner) = val.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('\\') => out.push('\\'),
                    Some('"') => out.push('"'),
                    Some(_) => {
                        return Err(AibError::msg(format!(
                            "swarm.toml line {line_no}: unsupported escape in a string (use \\n, \\r, \\t, \\\\ or \\\")"
                        )));
                    }
                    None => {
                        return Err(AibError::msg(format!(
                            "swarm.toml line {line_no}: trailing backslash in string"
                        )));
                    }
                }
            } else if ch == '"' {
                return Err(AibError::msg(format!(
                    "swarm.toml line {line_no}: unescaped quote in a string"
                )));
            } else {
                out.push(ch);
            }
        }
        Ok(out)
    } else if let Some(inner) = val
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .filter(|s| !s.contains('\''))
    {
        Ok(inner.to_string())
    } else {
        Err(AibError::msg(format!(
            "swarm.toml line {line_no}: expected a quoted string"
        )))
    }
}

fn parse_toml_u64(val: &str, line_no: usize) -> AibResult<u64> {
    val.replace('_', "").parse::<u64>().map_err(|_| {
        AibError::msg(format!(
            "swarm.toml line {line_no}: expected a non-negative integer"
        ))
    })
}

fn parse_toml_string_array(val: &str, line_no: usize) -> AibResult<Vec<String>> {
    let Some(inner) = val.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
        return Err(AibError::msg(format!(
            "swarm.toml line {line_no}: expected an array `[...]`"
        )));
    };
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let mut items = Vec::new();
    let mut start = 0usize;
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (i, ch) in trimmed.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            match ch {
                '\\' => escaped = true,
                '"' => in_double = false,
                _ => {}
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                ',' => {
                    let elem = trimmed[start..i].trim();
                    items.push(parse_toml_string(elem, line_no)?);
                    start = i + 1;
                }
                _ => {}
            }
        }
    }
    let tail = trimmed[start..].trim();
    if !tail.is_empty() {
        items.push(parse_toml_string(tail, line_no)?);
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_swarm_toml_and_expands_agents() {
        let toml = r#"
# Example swarm manifest
[swarm]
name = "alpha"
stagger_ms = 50
layout = "tile"

[[agents]]
id = "coord"
harness = "shell"
role = "coordinator"
args = ["-c", "echo # not a comment"]
env = ["FOO=bar", "BAZ=1,2"]
restart_policy = "on_failure"

[[agents]]
id = "worker"
harness = "shell"
role = "worker"
parent = "coord"
count = 2
cols = 100
rows = 30
restart_policy = 'always'
"#;
        let spec = SwarmSpec::from_toml_str(toml).unwrap();
        assert_eq!(spec.name, "alpha");
        assert_eq!(spec.stagger_ms, 50);
        assert_eq!(spec.layout, Some(AutoLayoutMode::Tile));
        assert_eq!(spec.agents.len(), 2);
        assert_eq!(spec.agents[0].args, vec!["-c", "echo # not a comment"]);
        assert_eq!(
            spec.agents[0].env,
            vec![("FOO".into(), "bar".into()), ("BAZ".into(), "1,2".into())]
        );
        assert_eq!(spec.agents[0].restart_policy, AgentRestartPolicy::OnFailure);

        let expanded = spec.expand_agents().unwrap();
        assert_eq!(expanded.len(), 3);
        assert_eq!(expanded[0].id, "coord");
        assert_eq!(expanded[0].group.as_deref(), Some("alpha"));
        assert_eq!(expanded[1].id, "worker-1");
        assert_eq!(expanded[1].parent.as_deref(), Some("coord"));
        assert_eq!(expanded[2].id, "worker-2");
        assert_eq!(expanded[2].cols, Some(100));
        assert_eq!(expanded[2].rows, Some(30));
        assert_eq!(expanded[2].restart_policy, AgentRestartPolicy::Always);
    }

    #[test]
    fn enforces_max_swarm_agents() {
        let toml = r#"
[swarm]
name = "too-big"

[[agents]]
id = "w"
count = 65
"#;
        let spec = SwarmSpec::from_toml_str(toml).unwrap();
        let err = spec.expand_agents().unwrap_err();
        assert!(err.to_string().contains("64"), "{err}");
    }

    #[test]
    fn rejects_invalid_syntax_and_unknown_keys() {
        assert!(SwarmSpec::from_toml_str("[unknown]\nx = 1").is_err());
        assert!(SwarmSpec::from_toml_str("[swarm]\nbogus = \"x\"").is_err());
        assert!(SwarmSpec::from_toml_str("[[agents]]\nharness = \"shell\"").is_err());
        assert!(SwarmSpec::from_toml_str("[[agents]]\nid = \"a\"\ncount = 0").is_err());
        assert!(SwarmSpec::from_toml_str("[[agents]]\nid = \"a\"\nenv = [\"NOEQUALS\"]").is_err());
        assert!(SwarmSpec::from_toml_str("[swarm]\nname = unquoted").is_err());
    }
}
