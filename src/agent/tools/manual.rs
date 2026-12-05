use std::path::Path;

use rig_core::completion::ToolAnnotations;
use rig_core::tool::{Tool, ToolContext, ToolExecutionError};
use schemars::JsonSchema;
use serde::Deserialize;

use super::schema_for_args;

const EMBEDDED_AGENTS_MD: &str = include_str!("../../../AGENTS.md");
const EMBEDDED_README_MD: &str = include_str!("../../../README.md");
const EMBEDDED_GEMINI_MD: &str = include_str!("../../../GEMINI.md");
const EMBEDDED_CHANGES_MD: &str = include_str!("../../../changes.md");

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ManualArgs {
    /// Question, command name (e.g. "/preview", "/crabs", "/permissions"), or keywords to search Sidnorez's own documentation.
    pub query: String,
    /// Optional specific doc to filter ("AGENTS.md", "README.md", "GEMINI.md", "changes.md").
    pub doc: Option<String>,
    /// Maximum matching sections to return (1-10, default: 4).
    pub max_matches: Option<usize>,
}

#[derive(Clone, Default)]
pub struct ManualTool;

impl ManualTool {
    pub fn new() -> Self {
        Self
    }
}

struct DocSection {
    doc_name: String,
    heading: String,
    body: String,
}

fn split_markdown_sections(doc_name: &str, content: &str) -> Vec<DocSection> {
    let mut sections = Vec::new();
    let mut cur_heading = format!("{} (Top)", doc_name);
    let mut cur_body = String::new();

    for line in content.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("## ") || trimmed.starts_with("### ") || trimmed.starts_with("# ") {
            if !cur_body.trim().is_empty() {
                sections.push(DocSection {
                    doc_name: doc_name.to_string(),
                    heading: cur_heading.clone(),
                    body: cur_body.trim().to_string(),
                });
                cur_body.clear();
            }
            cur_heading = trimmed.trim_start_matches('#').trim().to_string();
        } else {
            cur_body.push_str(line);
            cur_body.push('\n');
        }
    }
    if !cur_body.trim().is_empty() {
        sections.push(DocSection {
            doc_name: doc_name.to_string(),
            heading: cur_heading,
            body: cur_body.trim().to_string(),
        });
    }
    sections
}

fn load_manual_docs(doc_filter: Option<&str>) -> Vec<(String, String)> {
    let candidates = [
        ("AGENTS.md", EMBEDDED_AGENTS_MD),
        ("README.md", EMBEDDED_README_MD),
        ("GEMINI.md", EMBEDDED_GEMINI_MD),
        ("changes.md", EMBEDDED_CHANGES_MD),
    ];

    let filter_lower = doc_filter
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    let mut out = Vec::new();
    for (name, embedded) in candidates {
        if let Some(ref f) = filter_lower {
            if !name.to_ascii_lowercase().contains(f) {
                continue;
            }
        }
        // Prefer on-disk file in current working directory if running inside repo, else compiled-in docs
        let content =
            std::fs::read_to_string(Path::new(name)).unwrap_or_else(|_| embedded.to_string());
        out.push((name.to_string(), content));
    }
    out
}

impl Tool for ManualTool {
    const NAME: &'static str = "manual";
    type Args = ManualArgs;
    type Output = String;
    type Error = ToolExecutionError;

    fn description(&self) -> String {
        "Search Sidnorez's own documentation (AGENTS.md, README.md, GEMINI.md, changes.md) to accurately answer 'how do I...' or 'what does /command do' questions about Sidnorez itself.".to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        schema_for_args::<Self::Args>()
    }

    fn annotations(&self) -> ToolAnnotations {
        ToolAnnotations {
            read_only_hint: Some(true),
            destructive_hint: Some(false),
            idempotent_hint: Some(true),
            open_world_hint: Some(false),
            ..Default::default()
        }
    }

    async fn call(
        &self,
        _context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<Self::Output, Self::Error> {
        let q = args.query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return Err(ToolExecutionError::invalid_args("Query cannot be empty"));
        }
        let max_matches = args.max_matches.unwrap_or(4).clamp(1, 10);
        let terms: Vec<&str> = q.split_whitespace().filter(|t| t.len() >= 2).collect();

        let docs = load_manual_docs(args.doc.as_deref());
        let mut scored: Vec<(usize, DocSection)> = Vec::new();

        for (doc_name, content) in docs {
            for sec in split_markdown_sections(&doc_name, &content) {
                let haystack = format!("{}\n{}", sec.heading, sec.body).to_ascii_lowercase();
                let mut score = 0usize;
                if haystack.contains(&q) {
                    score += 50;
                }
                for term in &terms {
                    if sec.heading.to_ascii_lowercase().contains(term) {
                        score += 15;
                    }
                    if haystack.contains(term) {
                        score += 5;
                    }
                }
                if score > 0 {
                    scored.push((score, sec));
                }
            }
        }

        scored.sort_by_key(|a| std::cmp::Reverse(a.0));
        scored.truncate(max_matches);

        if scored.is_empty() {
            return Ok(format!(
                "No documentation sections matched '{}'. Try broader keywords (e.g. 'preview', 'spawn', 'permissions', 'schedule', 'crabs', 'compact').",
                args.query
            ));
        }

        let formatted: Vec<String> = scored
            .into_iter()
            .map(|(_, s)| {
                let snippet: String = s.body.chars().take(1800).collect();
                format!("### [{}] {}\n{}", s.doc_name, s.heading, snippet)
            })
            .collect();
        Ok(formatted.join("\n\n---\n\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_manual_searches_sidnorez_docs() {
        let mut tc = ToolContext::default();
        let res = ManualTool::new()
            .call(
                &mut tc,
                ManualArgs {
                    query: "spawn session directory".to_string(),
                    doc: Some("AGENTS.md".to_string()),
                    max_matches: Some(2),
                },
            )
            .await
            .unwrap();
        assert!(res.contains("AGENTS.md"));
        assert!(res.contains("/spawn"));
    }
}
