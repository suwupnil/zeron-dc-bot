pub struct MessageChunker;

impl MessageChunker {
    /// Formats any markdown pipe tables outside of code blocks into Discord-friendly cards (Option 3 style).
    pub fn format_tables(text: &str) -> String {
        let lines: Vec<&str> = text.lines().collect();
        let mut result = Vec::new();
        let mut i = 0;
        let mut in_code_block = false;

        while i < lines.len() {
            let line = lines[i];
            let trimmed = line.trim();

            if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                in_code_block = !in_code_block;
                result.push(line.to_string());
                i += 1;
                continue;
            }

            if in_code_block {
                result.push(line.to_string());
                i += 1;
                continue;
            }

            // Check if current line is a candidate table header row and next line is a separator row
            if i + 1 < lines.len() {
                if let Some(headers) = split_table_row(line) {
                    if let Some(sep) = split_table_row(lines[i + 1]) {
                        if is_separator_row(&sep)
                            && (headers.len() == sep.len()
                                || (headers.len() as isize - sep.len() as isize).abs() <= 1)
                        {
                            // Valid table found! Collect data rows
                            let mut data_rows = Vec::new();
                            i += 2; // skip header and separator

                            while i < lines.len() {
                                let row_line = lines[i];
                                let row_trimmed = row_line.trim();
                                if row_trimmed.is_empty()
                                    || row_trimmed.starts_with("```")
                                    || row_trimmed.starts_with("~~~")
                                {
                                    break;
                                }
                                if let Some(cells) = split_table_row(row_line) {
                                    if is_separator_row(&cells) {
                                        i += 1;
                                        continue;
                                    }
                                    data_rows.push(cells);
                                    i += 1;
                                } else {
                                    break;
                                }
                            }

                            let formatted_card = format_table_as_cards(&headers, &data_rows);
                            if !formatted_card.is_empty() {
                                for card_line in formatted_card.lines() {
                                    result.push(card_line.to_string());
                                }
                            }
                            continue;
                        }
                    }
                }
            }

            result.push(line.to_string());
            i += 1;
        }

        let mut output = result.join("\n");
        if text.ends_with('\n') {
            output.push('\n');
        }
        output
    }

    pub fn split_message(text: &str, max_len: usize) -> Vec<String> {
        let formatted = Self::format_tables(text);
        if formatted.len() <= max_len {
            return vec![formatted];
        }

        let mut chunks = Vec::new();
        let mut current_chunk = String::new();
        let mut active_code_block: Option<String> = None;

        for line in formatted.split_inclusive('\n') {
            // Check if this line toggles a code block
            let trimmed = line.trim();
            if trimmed.starts_with("```") {
                if active_code_block.is_some() {
                    active_code_block = None;
                } else {
                    let lang = trimmed.trim_start_matches('`').trim();
                    active_code_block = Some(lang.to_string());
                }
            }

            // If adding this line exceeds max_len
            if current_chunk.len() + line.len() > max_len && !current_chunk.is_empty() {
                // If we're inside a code block, close it for this chunk
                if let Some(ref _lang) = active_code_block {
                    current_chunk.push_str("\n```\n");
                }

                chunks.push(current_chunk);
                current_chunk = String::new();

                // Reopen the code block in the new chunk
                if let Some(ref lang) = active_code_block {
                    current_chunk.push_str(&format!("```{}\n", lang));
                }
            }

            // If a single line itself is longer than max_len (e.g. long URL or minified code)
            if line.len() > max_len {
                if !current_chunk.is_empty() {
                    chunks.push(current_chunk);
                    current_chunk = String::new();
                }
                let mut start = 0;
                while start < line.len() {
                    let mut end = std::cmp::min(start + max_len, line.len());
                    while end > start && !line.is_char_boundary(end) {
                        end -= 1;
                    }
                    if end == start {
                        // max_len < 4 and landed inside a multi-byte char: advance to next char boundary
                        end = start + 1;
                        while end < line.len() && !line.is_char_boundary(end) {
                            end += 1;
                        }
                    }
                    chunks.push(line[start..end].to_string());
                    start = end;
                }
            } else {
                current_chunk.push_str(line);
            }
        }

        if !current_chunk.is_empty() {
            chunks.push(current_chunk);
        }

        chunks
    }
}

fn split_table_row(line: &str) -> Option<Vec<String>> {
    let trimmed = line.trim();
    if !trimmed.contains('|') {
        return None;
    }
    let s = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let s = s.strip_suffix('|').unwrap_or(s);
    let cells: Vec<String> = s.split('|').map(|c| c.trim().to_string()).collect();
    if cells.len() >= 2 {
        Some(cells)
    } else {
        None
    }
}

fn is_separator_row(cells: &[String]) -> bool {
    if cells.is_empty() {
        return false;
    }
    cells.iter().all(|c| {
        let trimmed = c.trim();
        if trimmed.is_empty() {
            return false;
        }
        let dashes = trimmed.chars().filter(|&ch| ch == '-').count();
        let valid_chars = trimmed
            .chars()
            .all(|ch| ch == '-' || ch == ':' || ch.is_whitespace());
        dashes >= 1 && valid_chars
    })
}

fn format_table_as_cards(headers: &[String], rows: &[Vec<String>]) -> String {
    let mut out = String::new();
    if headers.is_empty() || rows.is_empty() {
        return out;
    }

    if headers.len() == 2 {
        for row in rows {
            let key = row.first().map(|s| s.as_str()).unwrap_or("").trim();
            let val = row.get(1).map(|s| s.as_str()).unwrap_or("").trim();
            if !key.is_empty() {
                let key_formatted = if key.starts_with("**") || key.starts_with("__") {
                    key.to_string()
                } else {
                    format!("**{}**", key)
                };
                if !val.is_empty() {
                    out.push_str(&format!("> • {}: {}\n", key_formatted, val));
                } else {
                    out.push_str(&format!("> • {}\n", key_formatted));
                }
            }
        }
    } else {
        for (idx, row) in rows.iter().enumerate() {
            let primary = row.first().map(|s| s.as_str()).unwrap_or("").trim();
            let mut sub_items = Vec::new();

            for (col_idx, val) in row.iter().enumerate().skip(1) {
                let col_name = headers
                    .get(col_idx)
                    .map(|s| s.as_str())
                    .unwrap_or("")
                    .trim();
                let val_trimmed = val.trim();
                if !val_trimmed.is_empty() {
                    if !col_name.is_empty() {
                        sub_items.push(format!("• {}: {}", col_name, val_trimmed));
                    } else {
                        sub_items.push(format!("• {}", val_trimmed));
                    }
                }
            }

            if !primary.is_empty() {
                let primary_formatted = if primary.starts_with("**") || primary.starts_with("__") {
                    primary.to_string()
                } else {
                    format!("**{}**", primary)
                };
                out.push_str(&format!("> {}\n", primary_formatted));
            }
            if !sub_items.is_empty() {
                out.push_str(&format!("> {}\n", sub_items.join(" ")));
            }
            if idx + 1 < rows.len() {
                out.push_str(">\n");
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_short_message_not_split() {
        let text = "Hello world!";
        let chunks = MessageChunker::split_message(text, 100);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0], "Hello world!");
    }

    #[test]
    fn test_split_with_code_block() {
        let text = "First line\n```rust\nfn main() {\n    println!(\"hello\");\n}\n```\nLast line";
        let chunks = MessageChunker::split_message(text, 40);
        assert!(chunks.len() >= 2);
    }

    #[test]
    fn test_split_long_multibyte_utf8_line_does_not_panic() {
        let text = "🦀".repeat(30); // 120 bytes, 4 bytes per emoji
        let chunks = MessageChunker::split_message(&text, 10);
        assert_eq!(chunks.concat(), text);
        assert!(chunks.iter().all(|c| c.len() <= 10));
    }
}
