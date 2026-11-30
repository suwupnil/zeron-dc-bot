use zeron_dc_bot::discord::formatter::MessageChunker;

#[test]
fn test_short_message_remains_single_chunk() {
    let msg = "Hello from Zeron bot!";
    let chunks = MessageChunker::split_message(msg, 2000);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0], msg);
}

#[test]
fn test_empty_message() {
    let chunks = MessageChunker::split_message("", 100);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0], "");
}

#[test]
fn test_split_preserves_code_blocks() {
    let code_msg = "Here is the code:\n```rust\nfn main() {\n    let answer = 42;\n    println!(\"{}\", answer);\n}\n```\nDone.";
    // Split with small limit to force chunking across code block
    let chunks = MessageChunker::split_message(code_msg, 60);
    assert!(
        chunks.len() >= 2,
        "Expected multiple chunks, got {}",
        chunks.len()
    );

    // First chunk should have closed the block
    let first = &chunks[0];
    assert!(first.contains("```rust"));
    assert!(first.ends_with("```\n"));

    // Second chunk should have reopened the block
    let second = &chunks[1];
    assert!(second.starts_with("```rust\n"));
}

#[test]
fn test_long_single_line() {
    let long_line = "A".repeat(500);
    let chunks = MessageChunker::split_message(&long_line, 100);
    assert_eq!(chunks.len(), 5);
    for chunk in chunks {
        assert_eq!(chunk.len(), 100);
    }
}

#[test]
fn test_format_tables_3_columns_option_3() {
    let input = "\
Here is the summary:

| Feature | Supported | Latency |
| :--- | :--- | :--- |
| Vector Search | Yes | 12ms |
| Image OCR | Yes | 450ms |
| Audio STT | Yes | 320ms |

Hope this helps!";

    let formatted = MessageChunker::format_tables(input);

    assert!(!formatted.contains("| Feature | Supported | Latency |"));
    assert!(!formatted.contains("| :--- | :--- | :--- |"));
    assert!(formatted.contains("> **Vector Search**"));
    assert!(formatted.contains("> • Supported: Yes • Latency: 12ms"));
    assert!(formatted.contains("> **Image OCR**"));
    assert!(formatted.contains("> • Supported: Yes • Latency: 450ms"));
    assert!(formatted.contains("> **Audio STT**"));
    assert!(formatted.contains("> • Supported: Yes • Latency: 320ms"));
    assert!(formatted.starts_with("Here is the summary:\n\n"));
    assert!(formatted.ends_with("\n\nHope this helps!"));
}

#[test]
fn test_format_tables_2_columns_key_value() {
    let input = "\
| Setting | Value |
| --- | --- |
| Model | devin/swe-2-flash |
| Effort | High |";

    let formatted = MessageChunker::format_tables(input);

    assert!(!formatted.contains("| Setting | Value |"));
    assert!(formatted.contains("> • **Model**: devin/swe-2-flash"));
    assert!(formatted.contains("> • **Effort**: High"));
}

#[test]
fn test_format_tables_preserves_inside_code_block() {
    let input = "\
```markdown
| Col 1 | Col 2 |
| --- | --- |
| A | B |
```";

    let formatted = MessageChunker::format_tables(input);
    assert_eq!(formatted, input);
}

#[test]
fn test_format_tables_ignores_pipe_in_normal_text() {
    let input = "Run `cat file | grep foo | sort` to view output.";
    let formatted = MessageChunker::format_tables(input);
    assert_eq!(formatted, input);
}
