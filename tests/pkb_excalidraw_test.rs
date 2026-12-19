use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};
use tempfile::NamedTempFile;

fn run_bin(args: &[&str]) -> (i32, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_pkb-excalidraw"))
        .args(args)
        .output()
        .expect("Failed to execute pkb-excalidraw binary");
    let code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    (code, stdout, stderr)
}

fn run_bin_env(args: &[&str], envs: &[(&str, &str)]) -> (i32, String, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_pkb-excalidraw"));
    cmd.args(args);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let output = cmd
        .output()
        .expect("Failed to execute pkb-excalidraw binary");
    let code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    (code, stdout, stderr)
}

fn run_bin_stdin(args: &[&str], input: &str) -> (i32, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_pkb-excalidraw"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Failed to spawn pkb-excalidraw binary");

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input.as_bytes()).unwrap();
    }

    let output = child.wait_with_output().expect("Failed to wait on child");
    let code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    (code, stdout, stderr)
}

#[test]
fn test_help_and_no_args() {
    let (code, _stdout, stderr) = run_bin(&[]);
    assert_eq!(code, 1);
    assert!(stderr.contains("Usage: pkb-excalidraw"));

    let (code, stdout, _stderr) = run_bin(&["--help"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("Usage: pkb-excalidraw"));

    let (code, stdout, _stderr) = run_bin(&["-h"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("Usage: pkb-excalidraw"));

    let (code, stdout, _stderr) = run_bin(&["help"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("NAME"));
}

#[test]
fn test_man_page_help_structure_and_coverage() {
    let (code, stdout, _stderr) = run_bin(&["--help"]);
    assert_eq!(code, 0);

    // Verify all 8 required man-page sections
    let required_sections = [
        "NAME",
        "SYNOPSIS",
        "DESCRIPTION",
        "COMMANDS",
        "OPTIONS",
        "EXAMPLES",
        "EXIT STATUS",
        "SEE ALSO",
    ];
    for sec in required_sections {
        assert!(stdout.contains(sec), "Help output missing section: {sec}");
    }

    // Verify every subcommand appears in the help
    let all_subcommands = [
        "summary",
        "map",
        "style",
        "check",
        "reindex",
        "diff",
        "struct-diff",
        "lib",
        "item",
        "nodes",
        "edges",
        "arrows",
        "inspect",
        "get",
        "add-node",
        "update-node",
        "add-text",
        "connect",
        "set-text",
        "fit",
        "move-elem",
        "delete-elem",
        "batch",
        "theme",
        "overlap",
        "arrows-check",
        "describe",
        "screenshot",
        "arrange",
        "align",
        "distribute",
        "group",
        "ungroup",
        "lock",
        "unlock",
        "duplicate",
        "update",
        "query",
        "apply",
        "export",
        "import",
        "snapshot",
        "clear",
    ];
    for cmd in all_subcommands {
        assert!(
            stdout.contains(cmd),
            "Help output missing subcommand: {cmd}"
        );
    }

    // Verify every flag appears in the help
    let all_flags = [
        "--fix",
        "--type",
        "--text",
        "--at",
        "--size",
        "--role",
        "--color",
        "--id",
        "--angle",
        "--roughness",
        "--fill-style",
        "--preset",
        "--font-size",
        "--from",
        "--to",
        "--label",
        "--curved",
        "--stroke-style",
        "--by",
        "--cascade-arrows",
        "--set",
        "--bbox",
        "--filter",
        "--filter-json",
        "--out",
        "--format",
        "--no-background",
        "--ids",
        "--group",
        "--offset",
        "--after",
        "--replace",
        "--yes",
        "--all",
        "--help",
        "--no-color",
    ];
    for flag in all_flags {
        assert!(stdout.contains(flag), "Help output missing flag: {flag}");
    }

    // Verify every command has an example
    assert!(stdout.contains("Example: pkb-excalidraw"));
}

#[test]
fn test_subcommand_help() {
    // help <subcommand>
    let (code, stdout, _stderr) = run_bin(&["help", "add-node"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("pkb-excalidraw add-node"));
    assert!(stdout.contains("--type"));
    assert!(stdout.contains("--role"));
    assert!(stdout.contains("EXAMPLES"));
    assert!(stdout.contains("pkb-excalidraw diagram.excalidraw add-node"));

    // <subcommand> --help
    let (code, stdout, _stderr) = run_bin(&["connect", "--help"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("pkb-excalidraw connect"));
    assert!(stdout.contains("--from"));
    assert!(stdout.contains("--to"));
    assert!(stdout.contains("--curved"));
    assert!(stdout.contains("--stroke-style"));
    assert!(stdout.contains("EXAMPLES"));

    // <subcommand> -h
    let (code, stdout, _stderr) = run_bin(&["update-node", "-h"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("pkb-excalidraw update-node"));
    assert!(stdout.contains("--roughness"));
    assert!(stdout.contains("--fill-style"));

    // unknown subcommand help errors with code 1
    let (code, _stdout, stderr) = run_bin(&["help", "nonexistent-subcommand-xyz"]);
    assert_eq!(code, 1);
    assert!(stderr.contains("Unknown subcommand"));
}

#[test]
fn test_help_color_handling() {
    // Piped output must be plain text (no ANSI escape sequences)
    let (code, stdout, _stderr) = run_bin(&["--help"]);
    assert_eq!(code, 0);
    assert!(
        !stdout.contains("\x1b["),
        "Piped output should NOT contain ANSI escapes"
    );

    // NO_COLOR=1 must be plain text
    let (code, stdout, _stderr) = run_bin_env(&["--help"], &[("NO_COLOR", "1")]);
    assert_eq!(code, 0);
    assert!(
        !stdout.contains("\x1b["),
        "NO_COLOR=1 output should NOT contain ANSI escapes"
    );

    // --no-color flag must be plain text
    let (code, stdout, _stderr) = run_bin(&["--no-color", "--help"]);
    assert_eq!(code, 0);
    assert!(
        !stdout.contains("\x1b["),
        "--no-color output should NOT contain ANSI escapes"
    );

    // --color=always must emit ANSI escapes
    let (code, stdout, _stderr) = run_bin(&["--color=always", "--help"]);
    assert_eq!(code, 0);
    assert!(
        stdout.contains("\x1b["),
        "--color=always output SHOULD contain ANSI escapes"
    );
}

#[test]
fn test_summary_mode_default_and_explicit() {
    let sample = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "r1",
                "type": "rectangle",
                "x": 100,
                "y": 200,
                "width": 50,
                "height": 60,
                "index": "a0",
                "isDeleted": false
            },
            {
                "id": "t1",
                "type": "text",
                "x": 110,
                "y": 210,
                "width": 30,
                "height": 20,
                "index": "a1",
                "text": "Hello",
                "originalText": "Hello",
                "isDeleted": false
            }
        ]
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), sample).unwrap();
    let path = file.path().to_str().unwrap();

    // Default mode is summary
    let (code, stdout, stderr) = run_bin(&[path]);
    assert_eq!(code, 0, "stderr: {}", stderr);
    assert!(stdout.contains("elements: 2  types: {'rectangle': 1, 'text': 1}"));
    assert!(stdout.contains("extents: x [100, 150]  y [200, 260]"));
    assert!(stdout.contains("max index: a1"));
    assert!(stdout.contains("array order == index order: True"));

    // Explicit summary mode
    let (code2, stdout2, _) = run_bin(&[path, "summary"]);
    assert_eq!(code2, 0);
    assert_eq!(stdout, stdout2);
}

#[test]
fn test_summary_empty_elements() {
    let sample = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": []
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), sample).unwrap();
    let path = file.path().to_str().unwrap();

    let (code, stdout, _) = run_bin(&[path, "summary"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("elements: 0  types: {}"));
    assert!(stdout.contains("extents: x [0, 0]  y [0, 0]"));
    assert!(stdout.contains("max index: "));
}

#[test]
fn test_map_mode_with_arrow_labels() {
    let sample = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "r1",
                "type": "rectangle",
                "x": 10,
                "y": 20,
                "width": 100,
                "height": 50,
                "backgroundColor": "#ffc9c9",
                "index": "a0",
                "boundElements": [{ "id": "t1", "type": "text" }]
            },
            {
                "id": "t1",
                "type": "text",
                "x": 15,
                "y": 25,
                "width": 80,
                "height": 30,
                "index": "a1",
                "text": "Box Label\nSubtext",
                "originalText": "Box Label\nSubtext",
                "containerId": "r1"
            },
            {
                "id": "a1",
                "type": "arrow",
                "x": 110,
                "y": 45,
                "width": 50,
                "height": 0,
                "index": "a2",
                "startBinding": { "elementId": "r1" },
                "endBinding": { "elementId": "r2" },
                "boundElements": [{ "id": "t2", "type": "text" }]
            },
            {
                "id": "t2",
                "type": "text",
                "x": 130,
                "y": 40,
                "width": 40,
                "height": 20,
                "index": "a3",
                "text": "Flow\nTransition",
                "originalText": "Flow\nTransition",
                "containerId": "a1"
            },
            {
                "id": "a2",
                "type": "arrow",
                "x": 110,
                "y": 50,
                "width": 50,
                "height": 0,
                "index": "a4",
                "startBinding": { "elementId": "r1" },
                "endBinding": { "elementId": "r2" }
            },
            {
                "id": "r2",
                "type": "rectangle",
                "x": 200,
                "y": 20,
                "width": 100,
                "height": 50,
                "backgroundColor": "transparent",
                "index": "a5"
            },
            {
                "id": "t3",
                "type": "text",
                "x": 350,
                "y": 50,
                "width": 60,
                "height": 20,
                "index": "a6",
                "text": "Standalone\nText",
                "originalText": "Standalone\nText"
            }
        ]
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), sample).unwrap();
    let path = file.path().to_str().unwrap();

    let (code, stdout, _) = run_bin(&[path, "map"]);
    assert_eq!(code, 0);

    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 5);

    // 1. r1 rectangle with label
    assert_eq!(
        lines[0],
        "r1\trectangle\t10,20\t100x50\t#ffc9c9\tBox Label / Subtext"
    );
    // 2. a1 arrow with label
    assert_eq!(lines[1], "a1\tarrow\tr1 -> r2\tFlow / Transition");
    // 3. a2 arrow without label
    assert_eq!(lines[2], "a2\tarrow\tr1 -> r2");
    // 4. r2 rectangle without label
    assert_eq!(lines[3], "r2\trectangle\t200,20\t100x50\ttransparent\t");
    // 5. t3 free text
    assert_eq!(lines[4], "t3\ttext\t350,50\tStandalone / Text");
}

#[test]
fn test_style_mode() {
    let sample = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "r1",
                "type": "rectangle",
                "roughness": 1,
                "fillStyle": "solid",
                "strokeStyle": "solid",
                "strokeWidth": 2,
                "fontFamily": 1,
                "fontSize": 20,
                "opacity": 100,
                "roundness": { "type": 3 }
            },
            {
                "id": "r2",
                "type": "rectangle",
                "roughness": 1,
                "fillStyle": "hachure",
                "strokeStyle": "dashed",
                "strokeWidth": 1,
                "fontFamily": 2,
                "fontSize": 16,
                "opacity": 80,
                "roundness": null
            },
            {
                "id": "r3",
                "type": "rectangle",
                "roughness": 2,
                "fillStyle": "solid",
                "strokeStyle": "solid",
                "strokeWidth": 2,
                "fontFamily": 1,
                "fontSize": 20,
                "opacity": 100,
                "roundness": { "type": 3 }
            }
        ]
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), sample).unwrap();
    let path = file.path().to_str().unwrap();

    let (code, stdout, _) = run_bin(&[path, "style"]);
    assert_eq!(code, 0);

    assert!(stdout.contains("roughness: modal=1  all={1: 2, 2: 1}"));
    assert!(stdout.contains("fillStyle: modal=solid  all={'solid': 2, 'hachure': 1}"));
    assert!(stdout.contains("strokeStyle: modal=solid  all={'solid': 2, 'dashed': 1}"));
    assert!(stdout.contains("strokeWidth: modal=2  all={2: 2, 1: 1}"));
    assert!(stdout.contains("fontFamily: modal=1  all={1: 2, 2: 1}"));
    assert!(stdout.contains("fontSize: modal=20  all={20: 2, 16: 1}"));
    assert!(stdout.contains("opacity: modal=100  all={100: 2, 80: 1}"));
    assert!(stdout.contains(r#"roundness (rectangles): modal={"type":3}"#));
}

#[test]
fn test_check_mode_success() {
    let sample = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "r1",
                "type": "rectangle",
                "index": "a0",
                "boundElements": [{ "id": "t1", "type": "text" }]
            },
            {
                "id": "t1",
                "type": "text",
                "index": "a1",
                "text": "Hello world",
                "originalText": "Hello\nworld",
                "containerId": "r1"
            },
            {
                "id": "r2",
                "type": "rectangle",
                "index": "a2"
            },
            {
                "id": "a1",
                "type": "arrow",
                "index": "a3",
                "startBinding": { "elementId": "r1" },
                "endBinding": { "elementId": "r2" }
            },
            {
                "id": "a_decorative",
                "type": "arrow",
                "index": "a4"
            }
        ]
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), sample).unwrap();
    let path = file.path().to_str().unwrap();

    let (code, stdout, _) = run_bin(&[path, "check"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("OK: 5 elements, ids unique, index-sorted, all bindings resolve"));
}

#[test]
fn test_check_mode_half_bound_arrow() {
    let sample = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "r1",
                "type": "rectangle",
                "index": "a0"
            },
            {
                "id": "a1",
                "type": "arrow",
                "index": "a1",
                "startBinding": { "elementId": "r1" }
            }
        ]
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), sample).unwrap();
    let path = file.path().to_str().unwrap();

    let (code, stdout, _) = run_bin(&[path, "check"]);
    assert_eq!(code, 1);
    assert!(stdout.contains("FAIL"));
    assert!(stdout.contains("arrow a1 is half-bound: startBinding=r1, endBinding=none"));
}

#[test]
fn test_check_mode_all_failure_cases() {
    let sample = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "dup",
                "type": "rectangle",
                "index": "a0"
            },
            {
                "id": "dup",
                "type": "rectangle",
                "index": "a0"
            },
            {
                "id": "no_idx",
                "type": "rectangle"
            },
            {
                "id": "dangling_arr",
                "type": "arrow",
                "index": "a1",
                "startBinding": { "elementId": "ghost1" },
                "endBinding": { "elementId": "ghost2" }
            },
            {
                "id": "t_orphan_container",
                "type": "text",
                "index": "a2",
                "containerId": "ghost_box",
                "text": "Alpha",
                "originalText": "Beta"
            },
            {
                "id": "r_no_backref",
                "type": "rectangle",
                "index": "a3"
            },
            {
                "id": "t_no_backref",
                "type": "text",
                "index": "a4",
                "containerId": "r_no_backref",
                "text": "Same",
                "originalText": "Same"
            },
            {
                "id": "r_dangling_bound",
                "type": "rectangle",
                "index": "a5",
                "boundElements": [{ "id": "ghost_bound", "type": "text" }]
            }
        ]
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), sample).unwrap();
    let path = file.path().to_str().unwrap();

    let (code, stdout, _) = run_bin(&[path, "check"]);
    assert_eq!(code, 1);
    assert!(stdout.contains("FAIL"));
    assert!(stdout.contains("duplicate ids: ['dup']"));
    assert!(stdout.contains("duplicate indices: ['a0']"));
    assert!(stdout.contains("elements missing index: ['no_idx']"));
    assert!(stdout.contains("dangling_arr.startBinding -> missing element ghost1"));
    assert!(stdout.contains("dangling_arr.endBinding -> missing element ghost2"));
    assert!(stdout.contains("text t_orphan_container bound to missing container ghost_box"));
    assert!(
        stdout.contains("container r_no_backref lacks boundElements backref to text t_no_backref")
    );
    assert!(stdout.contains("r_dangling_bound.boundElements -> missing element ghost_bound"));
    assert!(stdout.contains("t_orphan_container: text and originalText disagree in content"));
}

#[test]
fn test_diff_mode() {
    let sample1 = r##"{
        "type": "excalidraw",
        "elements": [
            { "id": "r1", "type": "rectangle", "x": 10, "y": 20, "width": 100, "height": 50, "backgroundColor": "transparent", "text": "Box 1" },
            { "id": "r2", "type": "rectangle", "x": 200, "y": 20, "width": 100, "height": 50, "backgroundColor": "#ff0000" },
            { "id": "a1", "type": "arrow", "x": 110, "y": 45, "width": 50, "height": 0, "startBinding": { "elementId": "r1" }, "endBinding": { "elementId": "r2" } }
        ]
    }"##;
    let sample2 = r##"{
        "type": "excalidraw",
        "elements": [
            { "id": "r1", "type": "rectangle", "x": 15, "y": 20, "width": 120, "height": 50, "backgroundColor": "#00ff00", "text": "Box One" },
            { "id": "a1", "type": "arrow", "x": 110, "y": 45, "width": 50, "height": 0, "startBinding": { "elementId": "r1" }, "endBinding": { "elementId": "r3" } },
            { "id": "r3", "type": "ellipse", "x": 250, "y": 20, "width": 80, "height": 80, "backgroundColor": "#0000ff" }
        ]
    }"##;

    let file1 = NamedTempFile::new().unwrap();
    fs::write(file1.path(), sample1).unwrap();
    let file2 = NamedTempFile::new().unwrap();
    fs::write(file2.path(), sample2).unwrap();

    let (code, stdout, _) = run_bin(&[
        file1.path().to_str().unwrap(),
        "diff",
        file2.path().to_str().unwrap(),
    ]);
    assert_eq!(code, 0);

    assert!(stdout.contains("Summary Diff: 3 elements -> 3 elements (delta: +0)"));
    assert!(stdout.contains("Type histogram changes:"));
    assert!(stdout.contains("  ellipse: 0 -> 1 (+1)"));
    assert!(stdout.contains("  rectangle: 2 -> 1 (-1)"));
    assert!(stdout.contains("Color histogram changes:"));
    assert!(stdout.contains("Disappeared elements (1):"));
    assert!(stdout.contains("  - [rectangle r2] pos=(200,20)"));
    assert!(stdout.contains("Added elements (1):"));
    assert!(stdout.contains("  - [ellipse r3] pos=(250,20)"));
    assert!(stdout.contains("Modified elements (1):"));
    assert!(stdout.contains("text: \"Box 1\" -> \"Box One\""));
    assert!(stdout.contains("position shifted by (+5,+0)"));
    assert!(stdout.contains("size: 100x50 -> 120x50"));
    assert!(stdout.contains("bg: transparent -> #00ff00"));
    assert!(stdout.contains("Topology / Arrow binding changes (1):"));
    assert!(stdout.contains("  - [arrow a1] start: r1 -> r1, end: r2 -> r3"));
}

#[test]
fn test_lib_and_item_mode() {
    let lib_sample = r##"{
        "type": "excalidrawlib",
        "version": 2,
        "source": "https://excalidraw.com",
        "libraryItems": [
            {
                "id": "lib1",
                "status": "published",
                "name": "Server Box",
                "elements": [
                    {
                        "id": "e1",
                        "type": "rectangle",
                        "x": 100,
                        "y": 200,
                        "width": 120,
                        "height": 80,
                        "index": "a0",
                        "groupIds": ["g1"],
                        "boundElements": [{ "id": "e2", "type": "text" }]
                    },
                    {
                        "id": "e2",
                        "type": "text",
                        "x": 110,
                        "y": 210,
                        "width": 100,
                        "height": 30,
                        "index": "a1",
                        "text": "Server",
                        "groupIds": ["g1"],
                        "containerId": "e1"
                    }
                ]
            },
            {
                "id": "lib2",
                "status": "published",
                "name": "Database Node",
                "elements": [
                    {
                        "id": "e3",
                        "type": "ellipse",
                        "x": 300,
                        "y": 400,
                        "width": 60,
                        "height": 60,
                        "index": "a0"
                    }
                ]
            }
        ]
    }"##;

    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), lib_sample).unwrap();
    let path = file.path().to_str().unwrap();

    // lib command
    let (code, stdout, _) = run_bin(&[path, "lib"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("2 items  (format v2, source https://excalidraw.com)"));
    assert!(stdout.contains("#0\tServer Box\t2 els\t120x80\trectangle+text"));
    assert!(stdout.contains("#1\tDatabase Node\t1 els\t60x60\tellipse"));

    // item command by name
    let (code2, stdout2, stderr2) =
        run_bin(&[path, "item", "Server", "--after", "a5", "--at", "500,600"]);
    assert_eq!(code2, 0, "stderr: {}", stderr2);

    let parsed: serde_json::Value =
        serde_json::from_str(&stdout2).expect("Output should be valid JSON");
    let arr = parsed.as_array().expect("Output should be array");
    assert_eq!(arr.len(), 2);

    // Verify properties of item 0 (rectangle)
    let r = &arr[0];
    assert_eq!(r["type"], "rectangle");
    assert_eq!(r["x"], 500.0);
    assert_eq!(r["y"], 600.0);
    assert_eq!(r["index"], "a6");
    assert_eq!(r["version"], 1);
    assert_eq!(r["isDeleted"], false);
    let r_id = r["id"].as_str().unwrap();
    assert_eq!(r_id.len(), 21);

    // Verify properties of item 1 (text)
    let t = &arr[1];
    assert_eq!(t["type"], "text");
    assert_eq!(t["x"], 510.0);
    assert_eq!(t["y"], 610.0);
    assert_eq!(t["index"], "a7");
    assert_eq!(t["text"], "Server");
    assert_eq!(t["containerId"], r_id); // Remapped containerId!

    // Verify boundElements backref remapped
    let bound_id = r["boundElements"][0]["id"].as_str().unwrap();
    assert_eq!(bound_id, t["id"].as_str().unwrap());

    // Verify group remapping
    let r_group = r["groupIds"][0].as_str().unwrap();
    let t_group = t["groupIds"][0].as_str().unwrap();
    assert_eq!(r_group, t_group);
    assert_ne!(r_group, "g1");
    assert_eq!(r_group.len(), 21);

    // item command by #1
    let (code3, stdout3, _) = run_bin(&[path, "item", "#1", "--after", "az"]);
    assert_eq!(code3, 0);
    let parsed3: serde_json::Value = serde_json::from_str(&stdout3).unwrap();
    assert_eq!(parsed3.as_array().unwrap().len(), 1);
    assert_eq!(parsed3[0]["index"], "b00");

    // An --after key with no readable integer part is rejected.
    let (code4, _, stderr4) = run_bin(&[path, "item", "#1", "--after", "b0"]);
    assert_eq!(code4, 1);
    assert!(
        stderr4.contains("cannot mint indices after \"b0\""),
        "stderr: {stderr4}"
    );
}

// ============================================================================
// New Extended Tests: struct-diff, nodes/edges/inspect/get, CRUD, theme, overlap, arrows-check
// ============================================================================

#[test]
fn test_struct_diff_mode() {
    let sample1 = r##"{
        "type": "excalidraw",
        "elements": [
            {
                "id": "node_auth",
                "type": "rectangle",
                "x": 100,
                "y": 100,
                "width": 140,
                "height": 60,
                "index": "a0",
                "customData": { "role": "emphasis" },
                "boundElements": [{ "id": "t_auth", "type": "text" }]
            },
            {
                "id": "t_auth",
                "type": "text",
                "index": "a1",
                "containerId": "node_auth",
                "text": "Auth Service",
                "originalText": "Auth Service"
            },
            {
                "id": "node_db",
                "type": "rectangle",
                "x": 400,
                "y": 100,
                "width": 140,
                "height": 60,
                "index": "a2",
                "customData": { "role": "surface" },
                "boundElements": [{ "id": "t_db", "type": "text" }, { "id": "edge_auth_db", "type": "arrow" }]
            },
            {
                "id": "t_db",
                "type": "text",
                "index": "a3",
                "containerId": "node_db",
                "text": "SQL Database",
                "originalText": "SQL Database"
            },
            {
                "id": "node_old",
                "type": "rectangle",
                "x": 100,
                "y": 300,
                "width": 100,
                "height": 50,
                "index": "a4",
                "boundElements": [{ "id": "t_old", "type": "text" }]
            },
            {
                "id": "t_old",
                "type": "text",
                "index": "a5",
                "containerId": "node_old",
                "text": "Deprecated Service",
                "originalText": "Deprecated Service"
            },
            {
                "id": "edge_auth_db",
                "type": "arrow",
                "index": "a6",
                "startBinding": { "elementId": "node_auth" },
                "endBinding": { "elementId": "node_db" },
                "boundElements": [{ "id": "t_edge", "type": "text" }]
            },
            {
                "id": "t_edge",
                "type": "text",
                "index": "a7",
                "containerId": "edge_auth_db",
                "text": "queries",
                "originalText": "queries"
            }
        ]
    }"##;

    let sample2 = r##"{
        "type": "excalidraw",
        "elements": [
            {
                "id": "node_auth",
                "type": "rectangle",
                "x": 100,
                "y": 100,
                "width": 140,
                "height": 60,
                "index": "a0",
                "customData": { "role": "info" },
                "boundElements": [{ "id": "t_auth", "type": "text" }]
            },
            {
                "id": "t_auth",
                "type": "text",
                "index": "a1",
                "containerId": "node_auth",
                "text": "Authentication Gateway",
                "originalText": "Authentication Gateway"
            },
            {
                "id": "node_db",
                "type": "rectangle",
                "x": 400,
                "y": 100,
                "width": 140,
                "height": 60,
                "index": "a2",
                "customData": { "role": "surface" },
                "boundElements": [{ "id": "t_db", "type": "text" }]
            },
            {
                "id": "t_db",
                "type": "text",
                "index": "a3",
                "containerId": "node_db",
                "text": "SQL Database",
                "originalText": "SQL Database"
            },
            {
                "id": "node_cache",
                "type": "rectangle",
                "x": 400,
                "y": 300,
                "width": 120,
                "height": 50,
                "index": "a4",
                "customData": { "role": "success" },
                "boundElements": [{ "id": "t_cache", "type": "text" }]
            },
            {
                "id": "t_cache",
                "type": "text",
                "index": "a5",
                "containerId": "node_cache",
                "text": "Redis Cache",
                "originalText": "Redis Cache"
            },
            {
                "id": "edge_auth_db",
                "type": "arrow",
                "index": "a6",
                "startBinding": { "elementId": "node_auth" },
                "endBinding": { "elementId": "node_cache" },
                "boundElements": [{ "id": "t_edge", "type": "text" }]
            },
            {
                "id": "t_edge",
                "type": "text",
                "index": "a7",
                "containerId": "edge_auth_db",
                "text": "reads from",
                "originalText": "reads from"
            }
        ]
    }"##;

    let file1 = NamedTempFile::new().unwrap();
    fs::write(file1.path(), sample1).unwrap();
    let file2 = NamedTempFile::new().unwrap();
    fs::write(file2.path(), sample2).unwrap();

    let (code, stdout, stderr) = run_bin(&[
        file1.path().to_str().unwrap(),
        "struct-diff",
        file2.path().to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "stderr: {}", stderr);

    // Added node
    assert!(stdout
        .contains(r#"+ node [node_cache] type="rectangle" label="Redis Cache" role="success""#));
    // Removed node
    assert!(stdout.contains(r#"- node [node_old] type="rectangle" label="Deprecated Service""#));
    // Relabeled node
    assert!(stdout
        .contains(r#"~ node [node_auth] relabeled: "Auth Service" -> "Authentication Gateway""#));
    // Role changed node
    assert!(stdout.contains(r#"~ node [node_auth] role: "emphasis" -> "info""#));
    // Retargeted edge
    assert!(stdout
        .contains("~ edge [edge_auth_db] retargeted: node_auth->node_db -> node_auth->node_cache"));
    // Relabeled edge
    assert!(stdout.contains(r#"~ edge [edge_auth_db] relabeled: "queries" -> "reads from""#));
}

#[test]
fn test_nodes_edges_inspect_and_get() {
    let sample = r##"{
        "type": "excalidraw",
        "elements": [
            {
                "id": "srv",
                "type": "rectangle",
                "x": 100,
                "y": 200,
                "width": 120,
                "height": 60,
                "index": "a0",
                "customData": { "role": "emphasis" },
                "boundElements": [{ "id": "srv_txt", "type": "text" }, { "id": "arr1", "type": "arrow" }]
            },
            {
                "id": "srv_txt",
                "type": "text",
                "x": 110,
                "y": 210,
                "width": 80,
                "height": 20,
                "index": "a1",
                "containerId": "srv",
                "text": "Server Core",
                "originalText": "Server Core"
            },
            {
                "id": "db",
                "type": "ellipse",
                "x": 400,
                "y": 200,
                "width": 80,
                "height": 80,
                "index": "a2",
                "customData": { "role": "surface" },
                "boundElements": [{ "id": "db_txt", "type": "text" }]
            },
            {
                "id": "db_txt",
                "type": "text",
                "index": "a3",
                "containerId": "db",
                "text": "Data Store",
                "originalText": "Data Store"
            },
            {
                "id": "arr1",
                "type": "arrow",
                "x": 220,
                "y": 230,
                "width": 180,
                "height": 0,
                "index": "a4",
                "startBinding": { "elementId": "srv" },
                "endBinding": { "elementId": "db" },
                "boundElements": [{ "id": "arr1_txt", "type": "text" }]
            },
            {
                "id": "arr1_txt",
                "type": "text",
                "index": "a5",
                "containerId": "arr1",
                "text": "sync",
                "originalText": "sync"
            }
        ]
    }"##;

    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), sample).unwrap();
    let path = file.path().to_str().unwrap();

    // nodes command
    let (code, stdout, _) = run_bin(&[path, "nodes"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("srv\trectangle\t100,200\t120x60\temphasis\tServer Core"));
    assert!(stdout.contains("db\tellipse\t400,200\t80x80\tsurface\tData Store"));

    // edges command
    let (code_e, stdout_e, _) = run_bin(&[path, "edges"]);
    assert_eq!(code_e, 0);
    assert!(stdout_e.contains("arr1\tsrv -> db\tsync"));

    // inspect command on node
    let (code_i, stdout_i, _) = run_bin(&[path, "inspect", "srv"]);
    assert_eq!(code_i, 0);
    assert!(stdout_i.contains("id: srv"));
    assert!(stdout_i.contains("type: rectangle"));
    assert!(stdout_i.contains("bounds: 100,200 120x60"));
    assert!(stdout_i.contains("label: Server Core"));
    assert!(stdout_i.contains("role: emphasis"));
    assert!(stdout_i.contains("outbound: [arr1]"));

    // inspect command on arrow
    let (code_ia, stdout_ia, _) = run_bin(&[path, "inspect", "arr1"]);
    assert_eq!(code_ia, 0);
    assert!(stdout_ia.contains("id: arr1"));
    assert!(stdout_ia.contains("type: arrow"));
    assert!(stdout_ia.contains("from: srv"));
    assert!(stdout_ia.contains("to: db"));
    assert!(stdout_ia.contains("label: sync"));

    // get command
    let (code_g, stdout_g, _) = run_bin(&[path, "get", "srv"]);
    assert_eq!(code_g, 0);
    let parsed: serde_json::Value = serde_json::from_str(&stdout_g).unwrap();
    assert_eq!(parsed["id"], "srv");
    assert_eq!(parsed["type"], "rectangle");
}

#[test]
fn test_crud_add_node_and_add_text() {
    let initial = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": []
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), initial).unwrap();
    let path = file.path().to_str().unwrap();

    // add-node
    let (code, stdout, stderr) = run_bin(&[
        path,
        "add-node",
        "--type",
        "rectangle",
        "--text",
        "User Auth Service",
        "--at",
        "150,250",
        "--role",
        "emphasis",
        "--id",
        "auth_node_1",
    ]);
    assert_eq!(code, 0, "stderr: {}", stderr);
    assert!(stdout.contains("OK: created node auth_node_1"));

    // Verify document state
    let content = fs::read_to_string(path).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&content).unwrap();
    let els = doc["elements"].as_array().unwrap();
    assert_eq!(els.len(), 2); // shape + text

    let shape = &els[0];
    assert_eq!(shape["id"], "auth_node_1");
    assert_eq!(shape["type"], "rectangle");
    assert_eq!(shape["x"], 150.0);
    assert_eq!(shape["y"], 250.0);
    assert_eq!(shape["customData"]["role"], "emphasis");
    assert_eq!(shape["backgroundColor"], "#c9b458"); // Theme gold

    let text = &els[1];
    assert_eq!(text["containerId"], "auth_node_1");
    assert_eq!(text["text"], "User Auth Service");
    assert_eq!(text["originalText"], "User Auth Service");

    // add-text
    let (code2, stdout2, stderr2) = run_bin(&[
        path,
        "add-text",
        "--text",
        "Free Annotation",
        "--at",
        "500,100",
        "--font-size",
        "18",
    ]);
    assert_eq!(code2, 0, "stderr: {}", stderr2);
    assert!(stdout2.contains("OK: created text"));

    // Check check validation
    let (code_chk, stdout_chk, _) = run_bin(&[path, "check"]);
    assert_eq!(code_chk, 0);
    assert!(stdout_chk.contains("OK: 3 elements, ids unique, index-sorted, all bindings resolve"));
}

#[test]
fn test_crud_connect() {
    let initial = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "n1",
                "type": "rectangle",
                "x": 100,
                "y": 100,
                "width": 100,
                "height": 50,
                "index": "a0"
            },
            {
                "id": "n2",
                "type": "rectangle",
                "x": 400,
                "y": 100,
                "width": 100,
                "height": 50,
                "index": "a1"
            }
        ]
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), initial).unwrap();
    let path = file.path().to_str().unwrap();

    let (code, stdout, stderr) = run_bin(&[
        path,
        "connect",
        "--from",
        "n1",
        "--to",
        "n2",
        "--label",
        "HTTPS POST",
    ]);
    assert_eq!(code, 0, "stderr: {}", stderr);
    assert!(stdout.contains("OK: connected n1 -> n2 with arrow"));

    // Verify arrow structure
    let content = fs::read_to_string(path).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&content).unwrap();
    let els = doc["elements"].as_array().unwrap();
    assert_eq!(els.len(), 4); // n1, n2, arrow, label text

    let arrow = els.iter().find(|e| e["type"] == "arrow").unwrap();
    assert_eq!(arrow["startBinding"]["elementId"], "n1");
    assert_eq!(arrow["endBinding"]["elementId"], "n2");

    let bound_text_id = arrow["boundElements"][0]["id"].as_str().unwrap();
    let label = els.iter().find(|e| e["id"] == bound_text_id).unwrap();
    assert_eq!(label["text"], "HTTPS POST");
    assert_eq!(label["originalText"], "HTTPS POST");
    assert_eq!(label["containerId"], arrow["id"]);

    // Check validity
    let (code_chk, stdout_chk, _) = run_bin(&[path, "check"]);
    assert_eq!(code_chk, 0, "check output: {}", stdout_chk);
}

#[test]
fn test_crud_set_text_and_fit() {
    let initial = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "box1",
                "type": "rectangle",
                "x": 100,
                "y": 100,
                "width": 100,
                "height": 50,
                "index": "a0",
                "boundElements": [{ "id": "txt1", "type": "text" }]
            },
            {
                "id": "txt1",
                "type": "text",
                "x": 110,
                "y": 115,
                "width": 80,
                "height": 20,
                "index": "a1",
                "containerId": "box1",
                "text": "Short",
                "originalText": "Short"
            }
        ]
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), initial).unwrap();
    let path = file.path().to_str().unwrap();

    let long_text = "Much Longer Text That Causes The Box To Center Grow Automatically";
    let (code, stdout, stderr) = run_bin(&[path, "set-text", "box1", long_text]);
    assert_eq!(code, 0, "stderr: {}", stderr);
    assert!(stdout.contains("OK: updated text for box1"));

    let content = fs::read_to_string(path).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&content).unwrap();
    let box1 = &doc["elements"][0];
    let txt1 = &doc["elements"][1];

    assert_eq!(txt1["text"], long_text);
    assert_eq!(txt1["originalText"], long_text);
    assert!(box1["width"].as_f64().unwrap() > 100.0);
}

#[test]
fn test_crud_move_elem() {
    let initial = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "box1",
                "type": "rectangle",
                "x": 100,
                "y": 100,
                "width": 100,
                "height": 50,
                "index": "a0",
                "boundElements": [{ "id": "txt1", "type": "text" }]
            },
            {
                "id": "txt1",
                "type": "text",
                "x": 110,
                "y": 115,
                "width": 80,
                "height": 20,
                "index": "a1",
                "containerId": "box1",
                "text": "Box",
                "originalText": "Box"
            },
            {
                "id": "arr",
                "type": "arrow",
                "x": 150,
                "y": 125,
                "width": 150,
                "height": 0,
                "index": "a2",
                "points": [[0.0, 0.0], [150.0, 0.0]],
                "startBinding": { "elementId": "box1" },
                "endBinding": { "elementId": "box2" }
            },
            {
                "id": "box2",
                "type": "rectangle",
                "x": 300,
                "y": 100,
                "width": 100,
                "height": 50,
                "index": "a3"
            }
        ]
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), initial).unwrap();
    let path = file.path().to_str().unwrap();

    let (code, stdout, stderr) = run_bin(&[path, "move-elem", "box1", "--by", "50,30"]);
    assert_eq!(code, 0, "stderr: {}", stderr);
    assert!(stdout.contains("OK: moved element box1"));

    let content = fs::read_to_string(path).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&content).unwrap();
    let box1 = &doc["elements"][0];
    let txt1 = &doc["elements"][1];
    let arr = &doc["elements"][2];

    assert_eq!(box1["x"], 150.0);
    assert_eq!(box1["y"], 130.0);
    assert_eq!(txt1["x"], 160.0);
    assert_eq!(txt1["y"], 145.0);

    // Arrow start moved by (+50,+30), so arrow x,y changed and relative endpoint adjusted
    assert_eq!(arr["x"], 200.0);
    assert_eq!(arr["y"], 155.0);
    assert_eq!(arr["points"][1][0], 100.0);
    assert_eq!(arr["points"][1][1], -30.0);
}

#[test]
fn test_crud_delete_elem_and_cascade() {
    let initial = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "box1",
                "type": "rectangle",
                "x": 100,
                "y": 100,
                "width": 100,
                "height": 50,
                "index": "a0",
                "boundElements": [{ "id": "txt1", "type": "text" }, { "id": "arr1", "type": "arrow" }]
            },
            {
                "id": "txt1",
                "type": "text",
                "index": "a1",
                "containerId": "box1",
                "text": "Box 1",
                "originalText": "Box 1"
            },
            {
                "id": "arr1",
                "type": "arrow",
                "index": "a2",
                "startBinding": { "elementId": "box1" },
                "endBinding": { "elementId": "box2" }
            },
            {
                "id": "box2",
                "type": "rectangle",
                "x": 300,
                "y": 100,
                "width": 100,
                "height": 50,
                "index": "a3"
            }
        ]
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), initial).unwrap();
    let path = file.path().to_str().unwrap();

    let (code, stdout, stderr) = run_bin(&[path, "delete-elem", "box1", "--cascade-arrows"]);
    assert_eq!(code, 0, "stderr: {}", stderr);
    assert!(stdout.contains("OK: deleted element box1"));

    let content = fs::read_to_string(path).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&content).unwrap();
    let els = doc["elements"].as_array().unwrap();

    // box1, txt1, and arr1 all deleted. Only box2 remains.
    assert_eq!(els.len(), 1);
    assert_eq!(els[0]["id"], "box2");

    let (code_chk, stdout_chk, _) = run_bin(&[path, "check"]);
    assert_eq!(code_chk, 0, "check: {}", stdout_chk);
}

#[test]
fn test_crud_batch_file_and_stdin() {
    let initial = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": []
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), initial).unwrap();
    let path = file.path().to_str().unwrap();

    let batch_json = r##"[
        {
            "action": "add-node",
            "type": "rectangle",
            "text": "Gateway",
            "at": [100, 100],
            "role": "emphasis",
            "id": "gw"
        },
        {
            "action": "add-node",
            "type": "rectangle",
            "text": "Worker",
            "at": [400, 100],
            "role": "success",
            "id": "wrk"
        },
        {
            "action": "connect",
            "from": "gw",
            "to": "wrk",
            "label": "dispatches"
        }
    ]"##;

    // Via stdin
    let (code, stdout, stderr) = run_bin_stdin(&[path, "batch", "-"], batch_json);
    assert_eq!(code, 0, "stderr: {}", stderr);
    assert!(stdout.contains("OK: applied 3 batch mutations atomically"));

    let (code_chk, stdout_chk, _) = run_bin(&[path, "check"]);
    assert_eq!(code_chk, 0, "check: {}", stdout_chk);

    // Verify nodes and edge exist
    let (code_m, stdout_m, _) = run_bin(&[path, "map"]);
    assert_eq!(code_m, 0);
    assert!(stdout_m.contains("Gateway"));
    assert!(stdout_m.contains("Worker"));
    assert!(stdout_m.contains("gw -> wrk\tdispatches"));
}

#[test]
fn test_theme_export_and_apply() {
    let initial = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "n1",
                "type": "rectangle",
                "x": 100,
                "y": 100,
                "width": 100,
                "height": 50,
                "index": "a0",
                "customData": { "role": "warning" }
            }
        ]
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), initial).unwrap();
    let path = file.path().to_str().unwrap();

    // Export theme
    let (code_exp, stdout_exp, _) = run_bin(&[path, "theme", "export"]);
    assert_eq!(code_exp, 0);
    let theme_val: serde_json::Value = serde_json::from_str(&stdout_exp).unwrap();
    assert_eq!(theme_val["name"], "retro-terminal");
    assert_eq!(theme_val["roles"]["warning"], "#ffa500");

    // Apply theme
    let (code_app, stdout_app, stderr_app) = run_bin(&[path, "theme", "apply", "default"]);
    assert_eq!(code_app, 0, "stderr: {}", stderr_app);
    assert!(stdout_app.contains("OK: applied theme 'retro-terminal'"));

    let content = fs::read_to_string(path).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&content).unwrap();
    assert_eq!(doc["elements"][0]["backgroundColor"], "#ffa500");
    assert_eq!(doc["elements"][0]["fillStyle"], "hachure");
}

#[test]
fn test_overlap_detection() {
    // 1. Overlapping sibling boxes
    let colliding_sample = r##"{
        "type": "excalidraw",
        "elements": [
            {
                "id": "boxA",
                "type": "rectangle",
                "x": 100,
                "y": 100,
                "width": 100,
                "height": 60,
                "text": "Box A"
            },
            {
                "id": "boxB",
                "type": "rectangle",
                "x": 150,
                "y": 120,
                "width": 100,
                "height": 60,
                "text": "Box B"
            }
        ]
    }"##;
    let file1 = NamedTempFile::new().unwrap();
    fs::write(file1.path(), colliding_sample).unwrap();
    let (code1, stdout1, _) = run_bin(&[file1.path().to_str().unwrap(), "overlap"]);
    assert_eq!(code1, 1);
    assert!(stdout1.contains("OVERLAP DETECTED"));
    assert!(stdout1.contains("boxA (Box A) overlaps with boxB (Box B)"));

    // 2. Nested parent box (not a collision)
    let nested_sample = r##"{
        "type": "excalidraw",
        "elements": [
            {
                "id": "parent",
                "type": "rectangle",
                "x": 50,
                "y": 50,
                "width": 400,
                "height": 300,
                "text": "Zone"
            },
            {
                "id": "child",
                "type": "rectangle",
                "x": 100,
                "y": 100,
                "width": 80,
                "height": 40,
                "text": "Child"
            }
        ]
    }"##;
    let file2 = NamedTempFile::new().unwrap();
    fs::write(file2.path(), nested_sample).unwrap();
    let (code2, stdout2, _) = run_bin(&[file2.path().to_str().unwrap(), "overlap"]);
    assert_eq!(code2, 0);
    assert!(stdout2.contains("OK: No overlapping elements detected."));
}

#[test]
fn test_arrows_check_detection() {
    // 1. Arrow cutting through unrelated box
    let cutting_sample = r##"{
        "type": "excalidraw",
        "elements": [
            {
                "id": "n1",
                "type": "rectangle",
                "x": 50,
                "y": 100,
                "width": 60,
                "height": 40,
                "text": "Node 1"
            },
            {
                "id": "obstacle",
                "type": "rectangle",
                "x": 200,
                "y": 90,
                "width": 80,
                "height": 60,
                "text": "Obstacle"
            },
            {
                "id": "n2",
                "type": "rectangle",
                "x": 400,
                "y": 100,
                "width": 60,
                "height": 40,
                "text": "Node 2"
            },
            {
                "id": "arrow1",
                "type": "arrow",
                "x": 80,
                "y": 120,
                "points": [[0.0, 0.0], [350.0, 0.0]],
                "startBinding": { "elementId": "n1" },
                "endBinding": { "elementId": "n2" }
            }
        ]
    }"##;
    let file1 = NamedTempFile::new().unwrap();
    fs::write(file1.path(), cutting_sample).unwrap();
    let (code1, stdout1, _) = run_bin(&[file1.path().to_str().unwrap(), "arrows-check"]);
    assert_eq!(code1, 1);
    assert!(stdout1.contains("ARROW INTERSECTION DETECTED"));
    assert!(stdout1.contains("arrow arrow1 cuts through box obstacle (Obstacle)"));

    // 2. Clean routing
    let clean_sample = r##"{
        "type": "excalidraw",
        "elements": [
            {
                "id": "n1",
                "type": "rectangle",
                "x": 50,
                "y": 100,
                "width": 60,
                "height": 40,
                "text": "Node 1"
            },
            {
                "id": "n2",
                "type": "rectangle",
                "x": 250,
                "y": 100,
                "width": 60,
                "height": 40,
                "text": "Node 2"
            },
            {
                "id": "arrow1",
                "type": "arrow",
                "x": 110,
                "y": 120,
                "points": [[0.0, 0.0], [140.0, 0.0]],
                "startBinding": { "elementId": "n1" },
                "endBinding": { "elementId": "n2" }
            }
        ]
    }"##;
    let file2 = NamedTempFile::new().unwrap();
    fs::write(file2.path(), clean_sample).unwrap();
    let (code2, stdout2, _) = run_bin(&[file2.path().to_str().unwrap(), "arrows-check"]);
    assert_eq!(code2, 0);
    assert!(stdout2.contains("OK: No arrow collisions detected."));
}

#[test]
fn test_regression_vulnerability_1_cascade_delete_labeled_arrow() {
    // Vulnerability 1: delete-elem --cascade-arrows on a node connected to a labeled arrow
    // cleanly removes node, arrows, and arrow labels without check failures.
    let sample = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "node1",
                "type": "rectangle",
                "x": 100,
                "y": 100,
                "width": 100,
                "height": 50,
                "index": "a0",
                "boundElements": [
                    { "id": "text1", "type": "text" },
                    { "id": "arrow1", "type": "arrow" }
                ]
            },
            {
                "id": "text1",
                "type": "text",
                "x": 110,
                "y": 115,
                "width": 80,
                "height": 20,
                "index": "a1",
                "containerId": "node1",
                "text": "Node 1",
                "originalText": "Node 1"
            },
            {
                "id": "arrow1",
                "type": "arrow",
                "x": 150,
                "y": 125,
                "width": 150,
                "height": 0,
                "index": "a2",
                "points": [[0.0, 0.0], [150.0, 0.0]],
                "startBinding": { "elementId": "node1" },
                "endBinding": { "elementId": "node2" },
                "boundElements": [
                    { "id": "arrow_label", "type": "text" }
                ]
            },
            {
                "id": "arrow_label",
                "type": "text",
                "x": 200,
                "y": 115,
                "width": 50,
                "height": 20,
                "index": "a3",
                "containerId": "arrow1",
                "text": "Connects",
                "originalText": "Connects"
            },
            {
                "id": "node2",
                "type": "rectangle",
                "x": 300,
                "y": 100,
                "width": 100,
                "height": 50,
                "index": "a4",
                "boundElements": [
                    { "id": "text2", "type": "text" },
                    { "id": "arrow1", "type": "arrow" }
                ]
            },
            {
                "id": "text2",
                "type": "text",
                "x": 310,
                "y": 115,
                "width": 80,
                "height": 20,
                "index": "a5",
                "containerId": "node2",
                "text": "Node 2",
                "originalText": "Node 2"
            }
        ]
    }"##;

    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), sample).unwrap();
    let path = file.path().to_str().unwrap();

    // Verify initial file passes check
    let (code_init, _, _) = run_bin(&[path, "check"]);
    assert_eq!(code_init, 0);

    // Delete node1 with --cascade-arrows
    let (code, stdout, stderr) = run_bin(&[path, "delete-elem", "node1", "--cascade-arrows"]);
    assert_eq!(code, 0, "stderr: {}", stderr);
    assert!(stdout.contains("OK: deleted element node1"));

    let content = fs::read_to_string(path).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&content).unwrap();
    let els = doc["elements"].as_array().unwrap();

    // node1, text1, arrow1, and arrow_label should all be deleted.
    // Only node2 and text2 should remain.
    assert_eq!(els.len(), 2);
    let surviving_ids: Vec<&str> = els.iter().map(|e| e["id"].as_str().unwrap()).collect();
    assert_eq!(surviving_ids, vec!["node2", "text2"]);

    // node2's boundElements must NOT contain arrow1 anymore
    let node2_bound = els[0]
        .get("boundElements")
        .and_then(|v| v.as_array())
        .unwrap();
    assert_eq!(node2_bound.len(), 1);
    assert_eq!(node2_bound[0]["id"], "text2");

    // Check mode must pass cleanly without dangling container references or bindings
    let (code_chk, stdout_chk, _) = run_bin(&[path, "check"]);
    assert_eq!(code_chk, 0, "check failed: {}", stdout_chk);
    assert!(stdout_chk.contains("OK: 2 elements"));
}

#[test]
fn test_regression_vulnerability_2_set_text_arrow_label_preserves_arrow_geometry() {
    // Vulnerability 2: set-text on arrow label text updates the text without distorting arrow geometry.
    let sample = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "node1",
                "type": "rectangle",
                "x": 50,
                "y": 100,
                "width": 80,
                "height": 40,
                "index": "a0",
                "boundElements": [{ "id": "arrow1", "type": "arrow" }]
            },
            {
                "id": "arrow1",
                "type": "arrow",
                "x": 90,
                "y": 120,
                "width": 200,
                "height": 50,
                "index": "a1",
                "points": [[0.0, 0.0], [200.0, 50.0]],
                "startBinding": { "elementId": "node1" },
                "endBinding": { "elementId": "node2" },
                "boundElements": [{ "id": "lbl1", "type": "text" }]
            },
            {
                "id": "lbl1",
                "type": "text",
                "x": 170,
                "y": 135,
                "width": 40,
                "height": 20,
                "index": "a2",
                "containerId": "arrow1",
                "text": "Short",
                "originalText": "Short"
            },
            {
                "id": "node2",
                "type": "rectangle",
                "x": 290,
                "y": 150,
                "width": 80,
                "height": 40,
                "index": "a3",
                "boundElements": [{ "id": "arrow1", "type": "arrow" }]
            }
        ]
    }"##;

    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), sample).unwrap();
    let path = file.path().to_str().unwrap();

    let long_label = "A Much Longer Arrow Label Text That Should Not Distort Arrow";
    let (code, stdout, stderr) = run_bin(&[path, "set-text", "lbl1", long_label]);
    assert_eq!(code, 0, "stderr: {}", stderr);
    assert!(stdout.contains("OK: updated text for lbl1"));

    let content = fs::read_to_string(path).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&content).unwrap();
    let arrow1 = &doc["elements"][1];
    let lbl1 = &doc["elements"][2];

    // Arrow geometry must be completely preserved
    assert_eq!(arrow1["x"], 90.0);
    assert_eq!(arrow1["y"], 120.0);
    assert_eq!(arrow1["width"], 200.0);
    assert_eq!(arrow1["height"], 50.0);
    assert_eq!(arrow1["points"][0][0], 0.0);
    assert_eq!(arrow1["points"][0][1], 0.0);
    assert_eq!(arrow1["points"][1][0], 200.0);
    assert_eq!(arrow1["points"][1][1], 50.0);

    // Label text updated
    assert_eq!(lbl1["text"], long_label);
    assert_eq!(lbl1["originalText"], long_label);
    assert!(lbl1["width"].as_f64().unwrap() > 40.0);

    // Midpoint of arrow: (90 + 100, 120 + 25) = (190, 145)
    let tw = lbl1["width"].as_f64().unwrap();
    let th = lbl1["height"].as_f64().unwrap();
    let expected_lx = 190.0 - tw / 2.0;
    let expected_ly = 145.0 - th / 2.0;
    assert!((lbl1["x"].as_f64().unwrap() - expected_lx).abs() < 1e-3);
    assert!((lbl1["y"].as_f64().unwrap() - expected_ly).abs() < 1e-3);

    // Also test updating via arrow container directly
    let (code2, stdout2, _) = run_bin(&[path, "set-text", "arrow1", "Direct Arrow Text"]);
    assert_eq!(code2, 0);
    assert!(stdout2.contains("OK: updated text for arrow1"));

    let content2 = fs::read_to_string(path).unwrap();
    let doc2: serde_json::Value = serde_json::from_str(&content2).unwrap();
    let arrow1_after = &doc2["elements"][1];
    let lbl1_after = &doc2["elements"][2];

    assert_eq!(arrow1_after["x"], 90.0);
    assert_eq!(arrow1_after["y"], 120.0);
    assert_eq!(arrow1_after["width"], 200.0);
    assert_eq!(arrow1_after["height"], 50.0);
    assert_eq!(lbl1_after["text"], "Direct Arrow Text");

    let (code_chk, stdout_chk, _) = run_bin(&[path, "check"]);
    assert_eq!(code_chk, 0, "check failed: {}", stdout_chk);
}

#[test]
fn test_regression_vulnerability_3_move_elem_translates_arrow_labels() {
    // Vulnerability 3: move-elem moves shapes, connected arrows, and arrow labels.
    let sample = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "node1",
                "type": "rectangle",
                "x": 100,
                "y": 100,
                "width": 100,
                "height": 50,
                "index": "a0",
                "boundElements": [
                    { "id": "text1", "type": "text" },
                    { "id": "arrow1", "type": "arrow" }
                ]
            },
            {
                "id": "text1",
                "type": "text",
                "x": 110,
                "y": 115,
                "width": 80,
                "height": 20,
                "index": "a1",
                "containerId": "node1",
                "text": "Node 1",
                "originalText": "Node 1"
            },
            {
                "id": "arrow1",
                "type": "arrow",
                "x": 150,
                "y": 125,
                "width": 150,
                "height": 0,
                "index": "a2",
                "points": [[0.0, 0.0], [150.0, 0.0]],
                "startBinding": { "elementId": "node1" },
                "endBinding": { "elementId": "node2" },
                "boundElements": [
                    { "id": "arrow_label", "type": "text" }
                ]
            },
            {
                "id": "arrow_label",
                "type": "text",
                "x": 205,
                "y": 115,
                "width": 40,
                "height": 20,
                "index": "a3",
                "containerId": "arrow1",
                "text": "Step",
                "originalText": "Step"
            },
            {
                "id": "node2",
                "type": "rectangle",
                "x": 300,
                "y": 100,
                "width": 100,
                "height": 50,
                "index": "a4",
                "boundElements": [
                    { "id": "text2", "type": "text" },
                    { "id": "arrow1", "type": "arrow" }
                ]
            },
            {
                "id": "text2",
                "type": "text",
                "x": 310,
                "y": 115,
                "width": 80,
                "height": 20,
                "index": "a5",
                "containerId": "node2",
                "text": "Node 2",
                "originalText": "Node 2"
            }
        ]
    }"##;

    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), sample).unwrap();
    let path = file.path().to_str().unwrap();

    // 1. Move node1 by (40, 20)
    let (code1, stdout1, stderr1) = run_bin(&[path, "move-elem", "node1", "--by", "40,20"]);
    assert_eq!(code1, 0, "stderr: {}", stderr1);
    assert!(stdout1.contains("OK: moved element node1"));

    let content1 = fs::read_to_string(path).unwrap();
    let doc1: serde_json::Value = serde_json::from_str(&content1).unwrap();
    let n1 = &doc1["elements"][0];
    let t1 = &doc1["elements"][1];
    let arr = &doc1["elements"][2];
    let lbl = &doc1["elements"][3];

    assert_eq!(n1["x"], 140.0);
    assert_eq!(n1["y"], 120.0);
    assert_eq!(t1["x"], 150.0);
    assert_eq!(t1["y"], 135.0);

    // Arrow start moved to (190, 145)
    assert_eq!(arr["x"], 190.0);
    assert_eq!(arr["y"], 145.0);

    // Arrow midpoint shifted by (+20, +10) -> label shifted from (205, 115) to (225, 125)
    assert_eq!(lbl["x"], 225.0);
    assert_eq!(lbl["y"], 125.0);

    // 2. Move node2 by (0, 40)
    let (code2, stdout2, _) = run_bin(&[path, "move-elem", "node2", "--by", "0,40"]);
    assert_eq!(code2, 0);
    assert!(stdout2.contains("OK: moved element node2"));

    let content2 = fs::read_to_string(path).unwrap();
    let doc2: serde_json::Value = serde_json::from_str(&content2).unwrap();
    let lbl2 = &doc2["elements"][3];

    // Label shifted by (0, +20) -> (225, 145)
    assert_eq!(lbl2["x"], 225.0);
    assert_eq!(lbl2["y"], 145.0);

    let (code_chk, stdout_chk, _) = run_bin(&[path, "check"]);
    assert_eq!(code_chk, 0, "check failed: {}", stdout_chk);
}

#[test]
fn test_regression_vulnerability_4_non_cascading_delete_strips_survivor_bound_elements() {
    // Vulnerability 4: Non-cascading delete-elem strips survivor boundElements.
    let sample = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "node1",
                "type": "rectangle",
                "x": 100,
                "y": 100,
                "width": 100,
                "height": 50,
                "index": "a0",
                "boundElements": [
                    { "id": "text1", "type": "text" },
                    { "id": "arrow1", "type": "arrow" }
                ]
            },
            {
                "id": "text1",
                "type": "text",
                "x": 110,
                "y": 115,
                "width": 80,
                "height": 20,
                "index": "a1",
                "containerId": "node1",
                "text": "Node 1",
                "originalText": "Node 1"
            },
            {
                "id": "arrow1",
                "type": "arrow",
                "x": 150,
                "y": 125,
                "width": 150,
                "height": 0,
                "index": "a2",
                "points": [[0.0, 0.0], [150.0, 0.0]],
                "startBinding": { "elementId": "node1" },
                "endBinding": { "elementId": "node2" },
                "boundElements": [
                    { "id": "arrow_label", "type": "text" }
                ]
            },
            {
                "id": "arrow_label",
                "type": "text",
                "x": 200,
                "y": 115,
                "width": 50,
                "height": 20,
                "index": "a3",
                "containerId": "arrow1",
                "text": "Label",
                "originalText": "Label"
            },
            {
                "id": "node2",
                "type": "rectangle",
                "x": 300,
                "y": 100,
                "width": 100,
                "height": 50,
                "index": "a4",
                "boundElements": [
                    { "id": "text2", "type": "text" },
                    { "id": "arrow1", "type": "arrow" }
                ]
            },
            {
                "id": "text2",
                "type": "text",
                "x": 310,
                "y": 115,
                "width": 80,
                "height": 20,
                "index": "a5",
                "containerId": "node2",
                "text": "Node 2",
                "originalText": "Node 2"
            }
        ]
    }"##;

    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), sample).unwrap();
    let path = file.path().to_str().unwrap();

    // 1. Delete node1 WITHOUT --cascade-arrows
    let (code, stdout, stderr) = run_bin(&[path, "delete-elem", "node1"]);
    assert_eq!(code, 0, "stderr: {}", stderr);
    assert!(stdout.contains("OK: deleted element node1"));

    let content = fs::read_to_string(path).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&content).unwrap();
    let els = doc["elements"].as_array().unwrap();

    // node1 and text1 deleted. arrow1, arrow_label, node2, text2 survive.
    assert_eq!(els.len(), 4);

    let arrow1 = els.iter().find(|e| e["id"] == "arrow1").unwrap();
    assert!(arrow1["startBinding"].is_null());
    assert!(arrow1["endBinding"].is_null());
    // arrow1 still retains its bound label
    assert_eq!(arrow1["boundElements"][0]["id"], "arrow_label");

    let node2 = els.iter().find(|e| e["id"] == "node2").unwrap();
    // node2's boundElements must NOT contain arrow1 anymore
    let node2_bound = node2["boundElements"].as_array().unwrap();
    assert_eq!(node2_bound.len(), 1);
    assert_eq!(node2_bound[0]["id"], "text2");

    let (code_chk, stdout_chk, _) = run_bin(&[path, "check"]);
    assert_eq!(code_chk, 0, "check failed: {}", stdout_chk);

    // 2. Now delete arrow1 directly
    let (code_del_arr, stdout_del_arr, _) = run_bin(&[path, "delete-elem", "arrow1"]);
    assert_eq!(code_del_arr, 0);
    assert!(stdout_del_arr.contains("OK: deleted element arrow1"));

    let content2 = fs::read_to_string(path).unwrap();
    let doc2: serde_json::Value = serde_json::from_str(&content2).unwrap();
    let els2 = doc2["elements"].as_array().unwrap();
    // arrow1 and arrow_label deleted, only node2 and text2 survive
    assert_eq!(els2.len(), 2);
    let surviving_ids2: Vec<&str> = els2.iter().map(|e| e["id"].as_str().unwrap()).collect();
    assert_eq!(surviving_ids2, vec!["node2", "text2"]);

    let (code_chk2, stdout_chk2, _) = run_bin(&[path, "check"]);
    assert_eq!(code_chk2, 0, "check failed: {}", stdout_chk2);
}

#[test]
fn test_regression_vulnerability_5_theme_apply_cascades_to_bound_text_and_container() {
    // Vulnerability 5: theme apply --id <id> styles both container and its bound text.
    let sample = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "box1",
                "type": "rectangle",
                "x": 100,
                "y": 100,
                "width": 100,
                "height": 50,
                "index": "a0",
                "strokeColor": "#000000",
                "backgroundColor": "transparent",
                "fillStyle": "solid",
                "roughness": 0,
                "customData": { "role": "warning" },
                "boundElements": [{ "id": "txt1", "type": "text" }]
            },
            {
                "id": "txt1",
                "type": "text",
                "x": 110,
                "y": 115,
                "width": 80,
                "height": 20,
                "index": "a1",
                "containerId": "box1",
                "fontFamily": 3,
                "strokeColor": "#000000",
                "text": "Box",
                "originalText": "Box"
            },
            {
                "id": "arrow1",
                "type": "arrow",
                "x": 200,
                "y": 125,
                "width": 100,
                "height": 0,
                "index": "a2",
                "points": [[0.0, 0.0], [100.0, 0.0]],
                "strokeColor": "#000000",
                "roughness": 0,
                "boundElements": [{ "id": "arr_lbl", "type": "text" }]
            },
            {
                "id": "arr_lbl",
                "type": "text",
                "x": 240,
                "y": 115,
                "width": 40,
                "height": 20,
                "index": "a3",
                "containerId": "arrow1",
                "fontFamily": 3,
                "strokeColor": "#000000",
                "text": "Flow",
                "originalText": "Flow"
            },
            {
                "id": "box2",
                "type": "rectangle",
                "x": 400,
                "y": 100,
                "width": 100,
                "height": 50,
                "index": "a4",
                "strokeColor": "#000000",
                "backgroundColor": "transparent",
                "fillStyle": "solid",
                "roughness": 0
            }
        ]
    }"##;

    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), sample).unwrap();
    let path = file.path().to_str().unwrap();

    // 1. Apply theme to box1 by ID -> styles both box1 and txt1
    let (code1, stdout1, stderr1) =
        run_bin(&[path, "theme", "apply", "retro-terminal", "--id", "box1"]);
    assert_eq!(code1, 0, "stderr: {}", stderr1);
    assert!(stdout1.contains("OK: applied theme 'retro-terminal' to 2 elements"));

    let content1 = fs::read_to_string(path).unwrap();
    let doc1: serde_json::Value = serde_json::from_str(&content1).unwrap();
    let box1 = &doc1["elements"][0];
    let txt1 = &doc1["elements"][1];
    let box2 = &doc1["elements"][4];

    // box1 styled
    assert_eq!(box1["fillStyle"], "hachure");
    assert_eq!(box1["roughness"], 2);
    assert_eq!(box1["strokeColor"], "#404040");
    assert_eq!(box1["backgroundColor"], "#ffa500");

    // txt1 cascaded theme
    assert_eq!(txt1["fontFamily"], 1);
    assert_eq!(txt1["strokeColor"], "#1a1a1a");

    // box2 untouched
    assert_eq!(box2["fillStyle"], "solid");
    assert_eq!(box2["roughness"], 0);
    assert_eq!(box2["strokeColor"], "#000000");

    // 2. Apply theme to arrow1 by ID -> styles both arrow1 and arr_lbl
    let (code2, stdout2, _) =
        run_bin(&[path, "theme", "apply", "retro-terminal", "--id", "arrow1"]);
    assert_eq!(code2, 0);
    assert!(stdout2.contains("OK: applied theme 'retro-terminal' to 2 elements"));

    let content2 = fs::read_to_string(path).unwrap();
    let doc2: serde_json::Value = serde_json::from_str(&content2).unwrap();
    let arrow1 = &doc2["elements"][2];
    let arr_lbl = &doc2["elements"][3];

    assert_eq!(arrow1["strokeColor"], "#404040");
    assert_eq!(arrow1["roughness"], 2);
    assert_eq!(arr_lbl["fontFamily"], 1);
    assert_eq!(arr_lbl["strokeColor"], "#1a1a1a");

    let (code_chk, stdout_chk, _) = run_bin(&[path, "check"]);
    assert_eq!(code_chk, 0, "check failed: {}", stdout_chk);
}

#[test]
fn test_describe_mode() {
    let sample = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "b1",
                "type": "rectangle",
                "x": 100,
                "y": 100,
                "width": 120,
                "height": 60,
                "index": "a0",
                "isDeleted": false,
                "boundElements": [{"id": "t1", "type": "text"}, {"id": "a1", "type": "arrow"}]
            },
            {
                "id": "t1",
                "type": "text",
                "x": 110,
                "y": 120,
                "width": 100,
                "height": 20,
                "index": "a1",
                "text": "Source Step",
                "originalText": "Source Step",
                "containerId": "b1",
                "isDeleted": false
            },
            {
                "id": "b2",
                "type": "rectangle",
                "x": 300,
                "y": 100,
                "width": 120,
                "height": 60,
                "index": "a2",
                "isDeleted": false,
                "boundElements": [{"id": "t2", "type": "text"}, {"id": "a1", "type": "arrow"}]
            },
            {
                "id": "t2",
                "type": "text",
                "x": 310,
                "y": 120,
                "width": 100,
                "height": 20,
                "index": "a3",
                "text": "Target Step",
                "originalText": "Target Step",
                "containerId": "b2",
                "isDeleted": false
            },
            {
                "id": "a1",
                "type": "arrow",
                "x": 220,
                "y": 130,
                "width": 80,
                "height": 0,
                "points": [[0, 0], [80, 0]],
                "startBinding": {"elementId": "b1", "focus": 0.0, "gap": 1.0},
                "endBinding": {"elementId": "b2", "focus": 0.0, "gap": 1.0},
                "index": "a4",
                "isDeleted": false
            }
        ]
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), sample).unwrap();
    let path = file.path().to_str().unwrap();

    let (code, stdout, stderr) = run_bin(&[path, "describe"]);
    assert_eq!(code, 0, "stderr: {}", stderr);
    assert!(stdout.contains("## Canvas Description"));
    assert!(stdout.contains("Bounding box:"));
    assert!(stdout.contains("Total elements: 5"));
    assert!(stdout.contains("### Elements"));
    assert!(stdout.contains("Source Step"));
    assert!(stdout.contains("Target Step"));
    assert!(stdout.contains("### Connections:"));
    assert!(stdout.contains("b1"));
    assert!(stdout.contains("b2"));
}

#[test]
fn test_screenshot_mode_svg() {
    let sample = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "r1",
                "type": "rectangle",
                "x": 50,
                "y": 50,
                "width": 100,
                "height": 60,
                "strokeColor": "#1e1e1e",
                "backgroundColor": "#a5d8ff",
                "fillStyle": "solid",
                "strokeWidth": 2,
                "roundness": {"type": 3},
                "index": "a0",
                "isDeleted": false
            },
            {
                "id": "t1",
                "type": "text",
                "x": 60,
                "y": 70,
                "width": 80,
                "height": 20,
                "text": "Test Box",
                "originalText": "Test Box",
                "fontSize": 16,
                "strokeColor": "#1e1e1e",
                "index": "a1",
                "isDeleted": false
            }
        ]
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), sample).unwrap();
    let path = file.path().to_str().unwrap();

    // 1. Stdout screenshot
    let (code, stdout, stderr) = run_bin(&[path, "screenshot"]);
    assert_eq!(code, 0, "stderr: {}", stderr);
    assert!(stdout.contains("<svg xmlns=\"http://www.w3.org/2000/svg\""));
    assert!(stdout.contains("<marker id=\"arrowhead\""));
    assert!(stdout.contains("<rect x=\"50.0\" y=\"50.0\""));
    assert!(stdout.contains("Test Box"));
    assert!(stdout.contains("</svg>"));

    // 2. File export screenshot
    let out_file = NamedTempFile::new().unwrap();
    let out_path = out_file.path().to_str().unwrap();
    let (code2, stdout2, stderr2) = run_bin(&[path, "screenshot", "--out", out_path]);
    assert_eq!(code2, 0, "stderr: {}", stderr2);
    assert!(stdout2.contains("\"success\": true"));
    assert!(stdout2.contains(out_path));

    let svg_content = fs::read_to_string(out_path).unwrap();
    assert!(svg_content.contains("<svg xmlns=\"http://www.w3.org/2000/svg\""));
    assert!(svg_content.contains("Test Box"));
}

#[test]
fn test_screenshot_svg_multiline_bound_text_wrapping() {
    let sample = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "box1",
                "type": "rectangle",
                "x": 100,
                "y": 100,
                "width": 140,
                "height": 90,
                "strokeColor": "#1e1e1e",
                "backgroundColor": "#a5d8ff",
                "fillStyle": "solid",
                "strokeWidth": 2,
                "roundness": {"type": 3},
                "index": "a0",
                "isDeleted": false,
                "boundElements": [{"id": "txt1", "type": "text"}]
            },
            {
                "id": "txt1",
                "type": "text",
                "containerId": "box1",
                "x": 110,
                "y": 120,
                "width": 120,
                "height": 50,
                "text": "Payment Processor Gateway Service",
                "originalText": "Payment Processor Gateway Service",
                "fontSize": 20,
                "fontFamily": 1,
                "textAlign": "center",
                "verticalAlign": "middle",
                "strokeColor": "#1e1e1e",
                "index": "a1",
                "isDeleted": false
            },
            {
                "id": "title1",
                "type": "text",
                "x": 40,
                "y": 20,
                "width": 200,
                "height": 40,
                "text": "Main Headline\nSub-headline Details",
                "originalText": "Main Headline\nSub-headline Details",
                "fontSize": 22,
                "fontFamily": 2,
                "textAlign": "left",
                "verticalAlign": "top",
                "strokeColor": "#1e1e1e",
                "index": "a2",
                "isDeleted": false
            }
        ]
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), sample).unwrap();
    let path = file.path().to_str().unwrap();

    let (code, stdout, stderr) = run_bin(&[path, "screenshot"]);
    assert_eq!(code, 0, "stderr: {}", stderr);

    // Verify SVG structure
    assert!(stdout.contains("<svg xmlns=\"http://www.w3.org/2000/svg\""));

    // Verify bound text was wrapped into multiple <tspan> rows
    // For box1 centered at x = 100 + 140/2 = 170.0
    assert!(stdout.contains("<tspan x=\"170.0\" y="), "stdout: {stdout}");
    assert!(stdout.contains("Payment"), "stdout: {stdout}");
    assert!(stdout.contains("Processor"), "stdout: {stdout}");
    assert!(stdout.contains("Gateway"), "stdout: {stdout}");
    assert!(stdout.contains("Service"), "stdout: {stdout}");

    // Verify headline preserved separate tspans
    assert!(stdout.contains("Main Headline</tspan>"), "stdout: {stdout}");
    assert!(
        stdout.contains("Sub-headline Details</tspan>"),
        "stdout: {stdout}"
    );
}

#[test]
fn test_query_mode() {
    let sample = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "r1",
                "type": "rectangle",
                "x": 100,
                "y": 100,
                "width": 100,
                "height": 50,
                "customData": {"role": "decision"},
                "index": "a0",
                "isDeleted": false
            },
            {
                "id": "e1",
                "type": "ellipse",
                "x": 400,
                "y": 400,
                "width": 80,
                "height": 80,
                "customData": {"role": "endpoint"},
                "index": "a1",
                "isDeleted": false
            }
        ]
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), sample).unwrap();
    let path = file.path().to_str().unwrap();

    // Query by type
    let (code1, stdout1, _) = run_bin(&[path, "query", "--type", "rectangle"]);
    assert_eq!(code1, 0);
    let res1: serde_json::Value = serde_json::from_str(&stdout1).unwrap();
    assert_eq!(res1.as_array().unwrap().len(), 1);
    assert_eq!(res1[0]["id"], "r1");

    // Query by bbox
    let (code2, stdout2, _) = run_bin(&[path, "query", "--bbox", "50,50,250,250"]);
    assert_eq!(code2, 0);
    let res2: serde_json::Value = serde_json::from_str(&stdout2).unwrap();
    assert_eq!(res2.as_array().unwrap().len(), 1);
    assert_eq!(res2[0]["id"], "r1");

    // Query by filter role=decision
    let (code3, stdout3, _) = run_bin(&[path, "query", "--filter", "customData.role=decision"]);
    assert_eq!(code3, 0);
    let res3: serde_json::Value = serde_json::from_str(&stdout3).unwrap();
    assert_eq!(res3.as_array().unwrap().len(), 1);
    assert_eq!(res3[0]["id"], "r1");

    // Query by filter-json
    let (code4, stdout4, _) = run_bin(&[path, "query", "--filter-json", "{\"type\": \"ellipse\"}"]);
    assert_eq!(code4, 0);
    let res4: serde_json::Value = serde_json::from_str(&stdout4).unwrap();
    assert_eq!(res4.as_array().unwrap().len(), 1);
    assert_eq!(res4[0]["id"], "e1");
}

#[test]
fn test_update_mode() {
    let sample = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "box1",
                "type": "rectangle",
                "x": 100,
                "y": 100,
                "width": 120,
                "height": 60,
                "backgroundColor": "#ffffff",
                "roughness": 0,
                "boundElements": [{"id": "txt1", "type": "text"}],
                "index": "a0",
                "isDeleted": false
            },
            {
                "id": "txt1",
                "type": "text",
                "x": 110,
                "y": 120,
                "width": 100,
                "height": 20,
                "text": "Initial Text",
                "originalText": "Initial Text",
                "containerId": "box1",
                "index": "a1",
                "isDeleted": false
            }
        ]
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), sample).unwrap();
    let path = file.path().to_str().unwrap();

    // 1. Update visual properties
    let (code1, stdout1, stderr1) = run_bin(&[
        path,
        "update",
        "box1",
        "--set",
        "{\"backgroundColor\": \"#ffcc00\", \"roughness\": 2}",
    ]);
    assert_eq!(code1, 0, "stderr: {}", stderr1);
    assert!(stdout1.contains("OK: updated element box1"));

    let content1 = fs::read_to_string(path).unwrap();
    let doc1: serde_json::Value = serde_json::from_str(&content1).unwrap();
    assert_eq!(doc1["elements"][0]["backgroundColor"], "#ffcc00");
    assert_eq!(doc1["elements"][0]["roughness"], 2);

    // 2. Update text via update command on container
    let (code2, _stdout2, stderr2) = run_bin(&[
        path,
        "update",
        "box1",
        "--set",
        "{\"text\": \"Updated Content\"}",
    ]);
    assert_eq!(code2, 0, "stderr: {}", stderr2);

    let content2 = fs::read_to_string(path).unwrap();
    let doc2: serde_json::Value = serde_json::from_str(&content2).unwrap();
    assert_eq!(doc2["elements"][1]["text"], "Updated Content");
    assert_eq!(doc2["elements"][1]["originalText"], "Updated Content");

    let (code_chk, stdout_chk, _) = run_bin(&[path, "check"]);
    assert_eq!(code_chk, 0, "check failed: {}", stdout_chk);
}

#[test]
fn test_arrange_align_and_distribute() {
    let sample = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "b1",
                "type": "rectangle",
                "x": 100,
                "y": 100,
                "width": 100,
                "height": 50,
                "index": "a0",
                "isDeleted": false
            },
            {
                "id": "b2",
                "type": "rectangle",
                "x": 200,
                "y": 200,
                "width": 80,
                "height": 50,
                "index": "a1",
                "isDeleted": false
            },
            {
                "id": "b3",
                "type": "rectangle",
                "x": 500,
                "y": 300,
                "width": 100,
                "height": 50,
                "index": "a2",
                "isDeleted": false
            }
        ]
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), sample).unwrap();
    let path = file.path().to_str().unwrap();

    // 1. Align left for b1 and b2
    let (code1, stdout1, stderr1) =
        run_bin(&[path, "arrange", "align", "--ids", "b1,b2", "--to", "left"]);
    assert_eq!(code1, 0, "stderr: {}", stderr1);
    assert!(stdout1.contains("OK: aligned 2 elements to left"));

    let content1 = fs::read_to_string(path).unwrap();
    let doc1: serde_json::Value = serde_json::from_str(&content1).unwrap();
    let b1_x = doc1["elements"][0]["x"].as_f64().unwrap();
    let b2_x = doc1["elements"][1]["x"].as_f64().unwrap();
    assert_eq!(b1_x, 100.0);
    assert_eq!(b2_x, 100.0);

    // 2. Distribute horizontally across b1, b2, b3
    let (code2, stdout2, stderr2) = run_bin(&[
        path,
        "arrange",
        "distribute",
        "--ids",
        "b1,b2,b3",
        "--to",
        "horizontal",
    ]);
    assert_eq!(code2, 0, "stderr: {}", stderr2);
    assert!(stdout2.contains("OK: distributed 3 elements horizontal"));

    let content2 = fs::read_to_string(path).unwrap();
    let doc2: serde_json::Value = serde_json::from_str(&content2).unwrap();
    let p1_x = doc2["elements"][0]["x"].as_f64().unwrap();
    let p2_x = doc2["elements"][1]["x"].as_f64().unwrap();
    let p3_x = doc2["elements"][2]["x"].as_f64().unwrap();
    // b1 (width 100) at 100, b3 (width 100) at 500. Total span = 500+100 - 100 = 500. Total width = 100+80+100 = 280.
    // Total gap = 500 - 280 = 220 / 2 = 110 gap.
    // p2_x should be 100 + 100 + 110 = 310.
    assert_eq!(p1_x, 100.0);
    assert_eq!(p2_x, 310.0);
    assert_eq!(p3_x, 500.0);
}

#[test]
fn test_arrange_group_ungroup_lock_duplicate() {
    let sample = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "b1",
                "type": "rectangle",
                "x": 100,
                "y": 100,
                "width": 100,
                "height": 50,
                "index": "a0",
                "isDeleted": false
            },
            {
                "id": "b2",
                "type": "rectangle",
                "x": 250,
                "y": 100,
                "width": 100,
                "height": 50,
                "index": "a1",
                "isDeleted": false
            }
        ]
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), sample).unwrap();
    let path = file.path().to_str().unwrap();

    // 1. Group b1 and b2
    let (code1, stdout1, stderr1) = run_bin(&[path, "arrange", "group", "--ids", "b1,b2"]);
    assert_eq!(code1, 0, "stderr: {}", stderr1);
    assert!(stdout1.contains("OK: grouped 2 elements"));

    let content1 = fs::read_to_string(path).unwrap();
    let doc1: serde_json::Value = serde_json::from_str(&content1).unwrap();
    let g1 = doc1["elements"][0]["groupIds"].as_array().unwrap();
    let g2 = doc1["elements"][1]["groupIds"].as_array().unwrap();
    assert_eq!(g1.len(), 1);
    assert_eq!(g1, g2);

    // 2. Lock b1
    let (code_lock, _, _) = run_bin(&[path, "arrange", "lock", "--ids", "b1"]);
    assert_eq!(code_lock, 0);
    let doc_locked: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(doc_locked["elements"][0]["locked"], true);

    // 3. Unlock b1
    let (code_unlock, _, _) = run_bin(&[path, "arrange", "unlock", "--ids", "b1"]);
    assert_eq!(code_unlock, 0);
    let doc_unlocked: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(doc_unlocked["elements"][0]["locked"], false);

    // 4. Duplicate b1 with offset 40, 60
    let (code_dup, stdout_dup, _) = run_bin(&[
        path,
        "arrange",
        "duplicate",
        "--ids",
        "b1",
        "--offset",
        "40,60",
    ]);
    assert_eq!(code_dup, 0);
    assert!(stdout_dup.contains("OK: duplicated 1 elements"));

    let doc_dup: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(doc_dup["elements"].as_array().unwrap().len(), 3);
    let dup_elem = &doc_dup["elements"][2];
    assert_ne!(dup_elem["id"], "b1");
    assert_eq!(dup_elem["x"], 140.0);
    assert_eq!(dup_elem["y"], 160.0);

    // 5. Ungroup b1 and b2
    let (code_ungroup, stdout_ungroup, _) =
        run_bin(&[path, "arrange", "ungroup", "--ids", "b1,b2"]);
    assert_eq!(code_ungroup, 0);
    assert!(stdout_ungroup.contains("OK: ungrouped 2 elements"));

    let (code_chk, stdout_chk, _) = run_bin(&[path, "check"]);
    assert_eq!(code_chk, 0, "check failed: {}", stdout_chk);
}

#[test]
fn test_apply_transactional_patch() {
    let sample = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "old1",
                "type": "rectangle",
                "x": 50,
                "y": 50,
                "width": 100,
                "height": 50,
                "index": "a0",
                "isDeleted": false
            },
            {
                "id": "del1",
                "type": "rectangle",
                "x": 200,
                "y": 50,
                "width": 100,
                "height": 50,
                "index": "a1",
                "isDeleted": false
            }
        ]
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), sample).unwrap();
    let path = file.path().to_str().unwrap();

    let patch = r##"{
        "create": [
            {
                "type": "diamond",
                "text": "Decision Diamond",
                "at": [300, 100],
                "size": [120, 80],
                "color": "#e03131"
            }
        ],
        "update": [
            {
                "id": "old1",
                "set": {
                    "backgroundColor": "#ffd43b"
                }
            }
        ],
        "delete": ["del1"]
    }"##;

    let patch_file = NamedTempFile::new().unwrap();
    fs::write(patch_file.path(), patch).unwrap();
    let patch_path = patch_file.path().to_str().unwrap();

    let (code, stdout, stderr) = run_bin(&[path, "apply", patch_path]);
    assert_eq!(code, 0, "stderr: {}", stderr);
    assert!(stdout.contains("OK: applied patch (created: 1, updated: 1, deleted: 1)"));

    let content = fs::read_to_string(path).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&content).unwrap();

    // Check old1 updated
    let old1 = doc["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "old1")
        .unwrap();
    assert_eq!(old1["backgroundColor"], "#ffd43b");

    // Check del1 deleted
    assert!(doc["elements"]
        .as_array()
        .unwrap()
        .iter()
        .all(|e| e["id"] != "del1" || e["isDeleted"] == true));

    // Check created diamond
    let diamond = doc["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["type"] == "diamond")
        .unwrap();
    assert_eq!(diamond["x"], 300.0);
    assert_eq!(diamond["y"], 100.0);

    let (code_chk, stdout_chk, _) = run_bin(&[path, "check"]);
    assert_eq!(code_chk, 0, "check failed: {}", stdout_chk);
}

#[test]
fn test_obsidian_markdown_roundtrip() {
    let obs_md = r##"---
excalidraw-plugin: parsed
tags: [excalidraw, test]
---
==Decomp and links==

# Excalidraw Data
## Text Elements
Starting text ^t1

## Drawing
```json
{
  "type": "excalidraw",
  "version": 2,
  "source": "https://excalidraw.com",
  "elements": [
    {
      "id": "b1",
      "type": "rectangle",
      "x": 100,
      "y": 100,
      "width": 140,
      "height": 70,
      "index": "a0",
      "boundElements": [{"id": "t1", "type": "text"}],
      "isDeleted": false
    },
    {
      "id": "t1",
      "type": "text",
      "x": 110,
      "y": 120,
      "width": 120,
      "height": 25,
      "text": "Starting text",
      "originalText": "Starting text",
      "containerId": "b1",
      "index": "a1",
      "isDeleted": false
    }
  ]
}
```
%%
"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), obs_md).unwrap();
    let path = file.path().to_str().unwrap();

    // 1. Check passes on obsidian file
    let (code_chk1, stdout_chk1, _) = run_bin(&[path, "check"]);
    assert_eq!(code_chk1, 0, "check failed: {}", stdout_chk1);

    // 2. Set text on obsidian file
    let (code_set, stdout_set, stderr_set) =
        run_bin(&[path, "set-text", "b1", "Obsidian Synced Text"]);
    assert_eq!(code_set, 0, "stderr: {}", stderr_set);
    assert!(stdout_set.contains("OK: updated text for b1"));

    // Verify raw file content preserved obsidian structure
    let content = fs::read_to_string(path).unwrap();
    assert!(content.contains("excalidraw-plugin: parsed"));
    assert!(content.contains("```json"));
    assert!(content.contains("## Text Elements"));
    assert!(content.contains("Obsidian Synced Text ^t1"));

    // 3. Add node on obsidian file
    let (code_add, stdout_add, stderr_add) = run_bin(&[
        path,
        "add-node",
        "--type",
        "ellipse",
        "--text",
        "Vault Note",
        "--at",
        "300,100",
    ]);
    assert_eq!(code_add, 0, "stderr: {}", stderr_add);
    assert!(stdout_add.contains("OK: created node"));

    let content_after = fs::read_to_string(path).unwrap();
    assert!(content_after.contains("Vault Note"));
    assert!(content_after.contains("excalidraw-plugin: parsed"));

    let (code_chk2, stdout_chk2, _) = run_bin(&[path, "check"]);
    assert_eq!(code_chk2, 0, "check failed: {}", stdout_chk2);
}

#[test]
fn test_snapshot_save_list_restore() {
    let sample = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "b1",
                "type": "rectangle",
                "x": 100,
                "y": 100,
                "width": 100,
                "height": 50,
                "index": "a0",
                "isDeleted": false
            }
        ]
    }"##;
    let dir = tempfile::tempdir().unwrap();
    let path_buf = dir.path().join("canvas.excalidraw");
    fs::write(&path_buf, sample).unwrap();
    let path = path_buf.to_str().unwrap();

    // 1. Save snapshot
    let (code_save, stdout_save, stderr_save) =
        run_bin(&[path, "snapshot", "save", "initial_state"]);
    assert_eq!(code_save, 0, "stderr: {}", stderr_save);
    assert!(stdout_save.contains("OK: saved snapshot 'initial_state'"));

    // 2. List snapshots
    let (code_list, stdout_list, stderr_list) = run_bin(&[path, "snapshot", "list"]);
    assert_eq!(code_list, 0, "stderr: {}", stderr_list);
    assert!(stdout_list.contains("initial_state"));

    // 3. Clear canvas
    let (code_clear, stdout_clear, _) = run_bin(&[path, "clear", "--yes"]);
    assert_eq!(code_clear, 0);
    assert!(stdout_clear.contains("OK: cleared canvas"));

    let doc_cleared: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(doc_cleared["elements"].as_array().unwrap().len(), 0);

    // 4. Restore snapshot
    let (code_rest, stdout_rest, stderr_rest) =
        run_bin(&[path, "snapshot", "restore", "initial_state"]);
    assert_eq!(code_rest, 0, "stderr: {}", stderr_rest);
    assert!(stdout_rest.contains("OK: restored snapshot 'initial_state' (1 elements)"));

    let doc_restored: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(doc_restored["elements"].as_array().unwrap().len(), 1);
    assert_eq!(doc_restored["elements"][0]["id"], "b1");
}

#[test]
fn test_clear_canvas_protection() {
    let sample = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "b1",
                "type": "rectangle",
                "x": 100,
                "y": 100,
                "width": 100,
                "height": 50,
                "index": "a0",
                "isDeleted": false
            }
        ]
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), sample).unwrap();
    let path = file.path().to_str().unwrap();

    // 1. Clear without --yes fails
    let (code_fail, _, stderr_fail) = run_bin(&[path, "clear"]);
    assert_eq!(code_fail, 1);
    assert!(stderr_fail.contains("pass --yes to confirm"));

    // 2. Clear with --yes succeeds
    let (code_ok, stdout_ok, _) = run_bin(&[path, "clear", "--yes"]);
    assert_eq!(code_ok, 0);
    assert!(stdout_ok.contains("OK: cleared canvas (1 elements removed)"));

    let doc: serde_json::Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(doc["elements"].as_array().unwrap().len(), 0);
}

fn stroke_style_canvas() -> NamedTempFile {
    let sample = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": [
            {
                "id": "b1",
                "type": "rectangle",
                "x": 100,
                "y": 100,
                "width": 100,
                "height": 50,
                "strokeStyle": "solid",
                "index": "a0",
                "isDeleted": false
            }
        ]
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), sample).unwrap();
    file
}

fn stroke_style_of(path: &str, id: &str) -> String {
    let doc: serde_json::Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    let el = doc["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == id)
        .unwrap_or_else(|| panic!("element {id} not found"));
    el["strokeStyle"].as_str().unwrap().to_string()
}

fn assert_check_passes(path: &str) {
    let (code, stdout, stderr) = run_bin(&[path, "check"]);
    assert_eq!(code, 0, "check failed: stdout={stdout} stderr={stderr}");
    println!("check: {}", stdout.trim());
}

#[test]
fn test_add_node_stroke_style() {
    for style in ["solid", "dashed", "dotted"] {
        let file = stroke_style_canvas();
        let path = file.path().to_str().unwrap();
        let id = format!("node_{style}");
        let (code, stdout, stderr) = run_bin(&[
            path,
            "add-node",
            "--text",
            "Styled",
            "--id",
            &id,
            "--stroke-style",
            style,
        ]);
        assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
        assert_eq!(stroke_style_of(path, &id), style);
        assert_check_passes(path);
    }

    let file = stroke_style_canvas();
    let path = file.path().to_str().unwrap();
    let (code, _, stderr) = run_bin(&[path, "add-node", "--text", "Bad", "--stroke-style", "wavy"]);
    assert_eq!(code, 1);
    assert!(stderr.contains("invalid stroke style"), "stderr={stderr}");
}

#[test]
fn test_update_node_stroke_style() {
    for style in ["dashed", "dotted", "solid"] {
        let file = stroke_style_canvas();
        let path = file.path().to_str().unwrap();
        if style == "solid" {
            fs::write(
                path,
                fs::read_to_string(path)
                    .unwrap()
                    .replace("\"solid\"", "\"dashed\""),
            )
            .unwrap();
        }
        let (code, stdout, stderr) =
            run_bin(&[path, "update-node", "--id", "b1", "--stroke-style", style]);
        assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
        assert_eq!(stroke_style_of(path, "b1"), style);
        assert_check_passes(path);
    }

    let file = stroke_style_canvas();
    let path = file.path().to_str().unwrap();
    let (code, _, stderr) = run_bin(&[path, "update-node", "--id", "b1", "--stroke-style", "wavy"]);
    assert_eq!(code, 1);
    assert!(stderr.contains("invalid stroke style"), "stderr={stderr}");
    assert_eq!(stroke_style_of(path, "b1"), "solid");
}

#[test]
fn test_set_stroke_style() {
    for style in ["dashed", "dotted", "solid"] {
        let file = stroke_style_canvas();
        let path = file.path().to_str().unwrap();
        if style == "solid" {
            fs::write(
                path,
                fs::read_to_string(path)
                    .unwrap()
                    .replace("\"solid\"", "\"dotted\""),
            )
            .unwrap();
        }
        let (code, stdout, stderr) = run_bin(&[path, "set-stroke-style", "b1", style]);
        assert_eq!(code, 0, "stdout={stdout} stderr={stderr}");
        assert!(
            stdout.contains(&format!("OK: set strokeStyle of b1 to {style}")),
            "stdout={stdout}"
        );
        assert_eq!(stroke_style_of(path, "b1"), style);
        assert_check_passes(path);
    }

    // Command-first ordering works too
    let file = stroke_style_canvas();
    let path = file.path().to_str().unwrap();
    let (code, _, stderr) = run_bin(&["set-stroke-style", path, "b1", "dashed"]);
    assert_eq!(code, 0, "stderr={stderr}");
    assert_eq!(stroke_style_of(path, "b1"), "dashed");

    // Invalid style is rejected and the file is untouched
    let file = stroke_style_canvas();
    let path = file.path().to_str().unwrap();
    let before = fs::read_to_string(path).unwrap();
    let (code, _, stderr) = run_bin(&[path, "set-stroke-style", "b1", "wavy"]);
    assert_eq!(code, 1);
    assert!(stderr.contains("invalid stroke style"), "stderr={stderr}");
    assert_eq!(fs::read_to_string(path).unwrap(), before);

    // Unknown element is rejected
    let (code, _, stderr) = run_bin(&[path, "set-stroke-style", "nope", "dashed"]);
    assert_eq!(code, 1);
    assert!(stderr.contains("not found"), "stderr={stderr}");

    // Missing arguments are rejected
    let (code, _, stderr) = run_bin(&[path, "set-stroke-style", "b1"]);
    assert_eq!(code, 1);
    assert!(
        stderr.contains("set-stroke-style requires"),
        "stderr={stderr}"
    );
}

#[test]
fn test_stroke_style_help() {
    let (code, stdout, _) = run_bin(&["--help"]);
    assert_eq!(code, 0);
    assert!(
        stdout.contains("set-stroke-style"),
        "man page missing set-stroke-style"
    );

    let (code, stdout, _) = run_bin(&["help", "set-stroke-style"]);
    assert_eq!(code, 0, "help set-stroke-style failed");
    assert!(stdout.contains("pkb-excalidraw set-stroke-style"));
    assert!(stdout.contains("solid, dashed, dotted"));

    for cmd in ["add-node", "update-node"] {
        let (code, stdout, _) = run_bin(&["help", cmd]);
        assert_eq!(code, 0);
        assert!(
            stdout.contains("--stroke-style"),
            "help {cmd} missing --stroke-style"
        );
    }
}

#[test]
fn test_batch_apply_stroke_style() {
    let initial = r##"{
        "type": "excalidraw",
        "version": 2,
        "elements": []
    }"##;
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), initial).unwrap();
    let path = file.path().to_str().unwrap();

    let batch_json = r##"[
        {
            "action": "add-node",
            "type": "rectangle",
            "text": "Solid",
            "at": [100, 100],
            "id": "node_solid",
            "stroke_style": "solid"
        },
        {
            "action": "add-node",
            "type": "rectangle",
            "text": "Dashed",
            "at": [300, 100],
            "id": "node_dashed",
            "strokeStyle": "dashed"
        },
        {
            "action": "add-node",
            "type": "rectangle",
            "text": "Dotted",
            "at": [500, 100],
            "id": "node_dotted"
        },
        {
            "action": "update-node",
            "id": "node_dotted",
            "stroke_style": "dotted"
        }
    ]"##;

    let (code, _stdout, stderr) = run_bin_stdin(&[path, "batch", "-"], batch_json);
    assert_eq!(code, 0, "stderr: {}", stderr);

    assert_eq!(stroke_style_of(path, "node_solid"), "solid");
    assert_eq!(stroke_style_of(path, "node_dashed"), "dashed");
    assert_eq!(stroke_style_of(path, "node_dotted"), "dotted");

    // Invalid style in batch aborts transaction
    let invalid_batch = r##"[
        {
            "action": "add-node",
            "type": "rectangle",
            "text": "Bad",
            "at": [100, 100],
            "id": "bad",
            "stroke_style": "wavy"
        }
    ]"##;
    let (code, _, stderr) = run_bin_stdin(&[path, "batch", "-"], invalid_batch);
    assert_eq!(code, 1);
    assert!(stderr.contains("invalid stroke style"), "stderr={stderr}");

    // Apply create with strokeStyle
    let apply_json = r##"{
        "create": [
            {
                "id": "added_by_apply",
                "type": "rectangle",
                "text": "Applied",
                "at": [100, 300],
                "strokeStyle": "dashed"
            }
        ]
    }"##;
    let (code, _, stderr) = run_bin_stdin(&[path, "apply", "-"], apply_json);
    assert_eq!(code, 0, "stderr: {}", stderr);
    assert_eq!(stroke_style_of(path, "added_by_apply"), "dashed");

    // Invalid style in apply
    let invalid_apply = r##"{
        "create": [
            {
                "id": "bad_apply",
                "type": "rectangle",
                "text": "Bad Apply",
                "at": [100, 500],
                "strokeStyle": "zigzag"
            }
        ]
    }"##;
    let (code, _, stderr) = run_bin_stdin(&[path, "apply", "-"], invalid_apply);
    assert_eq!(code, 1);
    assert!(stderr.contains("invalid stroke style"), "stderr={stderr}");
}

// ============================================================================
// Arrow endpoint trimming (connect) and fractional index minting
// ============================================================================

const BINDING_GAP: f64 = 5.0;

fn write_scene(elements: serde_json::Value) -> NamedTempFile {
    let doc = serde_json::json!({ "type": "excalidraw", "version": 2, "elements": elements });
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), serde_json::to_string_pretty(&doc).unwrap()).unwrap();
    file
}

fn shape(id: &str, kind: &str, x: f64, y: f64, w: f64, h: f64, index: &str) -> serde_json::Value {
    serde_json::json!({
        "id": id, "type": kind, "x": x, "y": y, "width": w, "height": h,
        "angle": 0, "index": index, "isDeleted": false, "boundElements": null
    })
}

fn read_elements(path: &str) -> Vec<serde_json::Value> {
    let doc: serde_json::Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    doc["elements"].as_array().unwrap().clone()
}

/// Absolute start and end points of the single arrow in the scene.
fn arrow_endpoints(path: &str) -> ((f64, f64), (f64, f64), serde_json::Value) {
    let els = read_elements(path);
    let arrow = els
        .iter()
        .find(|e| e["type"] == "arrow")
        .expect("arrow")
        .clone();
    let x = arrow["x"].as_f64().unwrap();
    let y = arrow["y"].as_f64().unwrap();
    let pts = arrow["points"].as_array().unwrap();
    let p0 = (
        x + pts[0][0].as_f64().unwrap(),
        y + pts[0][1].as_f64().unwrap(),
    );
    let last = &pts[pts.len() - 1];
    let p1 = (x + last[0].as_f64().unwrap(), y + last[1].as_f64().unwrap());
    (p0, p1, arrow)
}

fn assert_close(actual: (f64, f64), expected: (f64, f64), what: &str) {
    assert!(
        (actual.0 - expected.0).abs() < 1e-6 && (actual.1 - expected.1).abs() < 1e-6,
        "{what}: expected {expected:?}, got {actual:?}"
    );
}

fn assert_binding(arrow: &serde_json::Value, key: &str, id: &str) {
    assert_eq!(arrow[key]["elementId"], id, "{key}");
    assert_eq!(arrow[key]["focus"].as_f64(), Some(0.0), "{key}.focus");
    assert_eq!(arrow[key]["gap"].as_f64(), Some(BINDING_GAP), "{key}.gap");
}

#[test]
fn test_connect_trims_endpoints_to_rectangle_boundary() {
    // Centres at (80,30) and (480,230). The centre line leaves n1 through its
    // bottom edge (y=60) and enters n2 through its top edge (y=200).
    let file = write_scene(serde_json::json!([
        shape("n1", "rectangle", 0.0, 0.0, 160.0, 60.0, "a0"),
        shape("n2", "rectangle", 400.0, 200.0, 160.0, 60.0, "a1"),
    ]));
    let path = file.path().to_str().unwrap();
    let (code, _, stderr) = run_bin(&[path, "connect", "--from", "n1", "--to", "n2"]);
    assert_eq!(code, 0, "stderr: {stderr}");

    let (start, end, arrow) = arrow_endpoints(path);
    assert_close(
        start,
        (150.0, 65.0),
        "start lands gap outside n1's bottom edge",
    );
    assert_close(end, (410.0, 195.0), "end lands gap outside n2's top edge");
    assert_close(
        (
            arrow["width"].as_f64().unwrap(),
            arrow["height"].as_f64().unwrap(),
        ),
        (260.0, 130.0),
        "arrow width/height span the trimmed segment",
    );
    assert_binding(&arrow, "startBinding", "n1");
    assert_binding(&arrow, "endBinding", "n2");
}

#[test]
fn test_connect_trims_endpoints_to_ellipse_and_diamond_boundary() {
    let file = write_scene(serde_json::json!([
        shape("e1", "ellipse", 0.0, 0.0, 100.0, 60.0, "a0"),
        shape("d1", "diamond", 300.0, 0.0, 100.0, 60.0, "a1"),
    ]));
    let path = file.path().to_str().unwrap();

    // Horizontal: ellipse right vertex (100,30) + gap; diamond left vertex (300,30) - gap.
    let (code, _, stderr) = run_bin(&[path, "connect", "--from", "e1", "--to", "d1"]);
    assert_eq!(code, 0, "stderr: {stderr}");
    let (start, end, arrow) = arrow_endpoints(path);
    assert_close(start, (105.0, 30.0), "ellipse start");
    assert_close(end, (295.0, 30.0), "diamond end");
    assert_binding(&arrow, "startBinding", "e1");
    assert_binding(&arrow, "endBinding", "d1");

    // Diagonal ellipse -> ellipse connection.
    let file2 = write_scene(serde_json::json!([
        shape("e1", "ellipse", 0.0, 0.0, 100.0, 60.0, "a0"),
        shape("e2", "ellipse", 400.0, 300.0, 100.0, 60.0, "a1"),
    ]));
    let path2 = file2.path().to_str().unwrap();
    let (code, _, stderr) = run_bin(&[path2, "connect", "--from", "e1", "--to", "e2"]);
    assert_eq!(code, 0, "stderr: {stderr}");
    let (start, end, _) = arrow_endpoints(path2);
    // Each endpoint lies on its ellipse grown by the gap, on the centre line.
    let on_grown_ellipse = |p: (f64, f64), c: (f64, f64)| {
        let a = 50.0 + BINDING_GAP;
        let b = 30.0 + BINDING_GAP;
        ((p.0 - c.0) / a).powi(2) + ((p.1 - c.1) / b).powi(2)
    };
    assert!(
        (on_grown_ellipse(start, (50.0, 30.0)) - 1.0).abs() < 1e-9,
        "start {start:?}"
    );
    assert!(
        (on_grown_ellipse(end, (450.0, 330.0)) - 1.0).abs() < 1e-9,
        "end {end:?}"
    );
    let cross = (start.0 - 50.0) * (330.0 - 30.0) - (start.1 - 30.0) * (450.0 - 50.0);
    assert!(cross.abs() < 1e-6, "start is on the centre line");

    // Vertical: from the diamond's top vertex (50,300) up to the ellipse's bottom (50,60).
    let file3 = write_scene(serde_json::json!([
        shape("e1", "ellipse", 0.0, 0.0, 100.0, 60.0, "a0"),
        shape("d2", "diamond", 0.0, 300.0, 100.0, 60.0, "a1"),
    ]));
    let path3 = file3.path().to_str().unwrap();
    let (code, _, stderr) = run_bin(&[path3, "connect", "--from", "d2", "--to", "e1"]);
    assert_eq!(code, 0, "stderr: {stderr}");
    let (start, end, _) = arrow_endpoints(path3);
    assert_close(start, (50.0, 295.0), "diamond top vertex - gap");
    assert_close(end, (50.0, 65.0), "ellipse bottom vertex + gap");
}

/// Mirror of fractional-indexing's `validateOrderKey` for the base-62 alphabet.
fn is_valid_order_key(key: &str) -> bool {
    let b = key.as_bytes();
    let Some(&head) = b.first() else { return false };
    let int_len = match head {
        b'a'..=b'z' => (head - b'a') as usize + 2,
        b'A'..=b'Z' => (b'Z' - head) as usize + 2,
        _ => return false,
    };
    if b.len() < int_len || key == format!("A{}", "0".repeat(26)) {
        return false;
    }
    if !b.iter().all(|c| c.is_ascii_alphanumeric()) {
        return false;
    }
    b.len() == int_len || *b.last().unwrap() != b'0'
}

fn assert_indices_valid_and_compact(path: &str, max_len: usize) {
    let els = read_elements(path);
    let idx: Vec<String> = els
        .iter()
        .map(|e| e["index"].as_str().unwrap().to_string())
        .collect();
    for k in &idx {
        assert!(
            is_valid_order_key(k),
            "invalid fractional index {k:?} in {idx:?}"
        );
        assert!(
            k.len() <= max_len,
            "index {k:?} longer than {max_len} in {idx:?}"
        );
    }
    assert!(
        idx.windows(2).all(|w| w[0] < w[1]),
        "indices not strictly increasing: {idx:?}"
    );
}

#[test]
fn test_add_node_and_connect_mint_compact_valid_indices() {
    let file = write_scene(serde_json::json!([]));
    let path = file.path().to_str().unwrap();
    // 26 add-node + 25 connect = 51 successive mutating CLI calls (> 50 required).
    for i in 0..26 {
        let id = format!("n{i}");
        let at = format!("{},0", i * 200);
        let (code, _, stderr) = run_bin(&[
            path,
            "add-node",
            "--type",
            "rectangle",
            "--text",
            "Node",
            "--id",
            &id,
            "--at",
            &at,
        ]);
        assert_eq!(code, 0, "stderr: {stderr}");
        if i > 0 {
            let prev = format!("n{}", i - 1);
            let (code, _, stderr) = run_bin(&[
                path, "connect", "--from", &prev, "--to", &id, "--label", "next",
            ]);
            assert_eq!(code, 0, "stderr: {stderr}");
        }
    }
    // 26 nodes x 2 + 25 labelled arrows x 2 = 102 elements, keys stay bounded (<= 3 chars).
    assert_eq!(read_elements(path).len(), 102);
    assert_indices_valid_and_compact(path, 3);
    let (code, stdout, _) = run_bin(&[path, "check"]);
    assert_eq!(code, 0, "check: {stdout}");
}

#[test]
fn test_check_reports_invalid_and_non_monotonic_index_keys() {
    // Keys the old minter produced: trailing-zero fractional parts.
    let bad_format = write_scene(serde_json::json!([
        shape("r1", "rectangle", 0.0, 0.0, 10.0, 10.0, "a0"),
        shape("r2", "rectangle", 20.0, 0.0, 10.0, 10.0, "a000"),
        shape("r3", "rectangle", 40.0, 0.0, 10.0, 10.0, "a00100"),
    ]));
    let (code, stdout, _) = run_bin(&[bad_format.path().to_str().unwrap(), "check"]);
    assert_eq!(code, 1, "check must fail on malformed keys: {stdout}");
    assert!(
        stdout.contains("invalid fractional index"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("a000") && stdout.contains("a00100"),
        "stdout: {stdout}"
    );
    assert!(
        !stdout.contains("r1"),
        "a0 is valid and must not be reported: {stdout}"
    );

    let bad_head = write_scene(serde_json::json!([
        shape("r1", "rectangle", 0.0, 0.0, 10.0, 10.0, "0"),
        shape("r2", "rectangle", 20.0, 0.0, 10.0, 10.0, "b0"),
    ]));
    let (code, stdout, _) = run_bin(&[bad_head.path().to_str().unwrap(), "check"]);
    assert_eq!(code, 1, "stdout: {stdout}");
    assert!(
        stdout.contains("invalid fractional index"),
        "stdout: {stdout}"
    );

    let out_of_order = write_scene(serde_json::json!([
        shape("r1", "rectangle", 0.0, 0.0, 10.0, 10.0, "a2"),
        shape("r2", "rectangle", 20.0, 0.0, 10.0, 10.0, "a1"),
    ]));
    let (code, stdout, _) = run_bin(&[out_of_order.path().to_str().unwrap(), "check"]);
    assert_eq!(code, 1, "stdout: {stdout}");
    assert!(stdout.contains("not sorted by index"), "stdout: {stdout}");
}

#[test]
fn test_atomic_save_refuses_invalid_fractional_index_keys() {
    // Valid initial scene
    let file = write_scene(serde_json::json!([
        shape("r1", "rectangle", 0.0, 0.0, 100.0, 50.0, "a0"),
        shape("r2", "rectangle", 200.0, 0.0, 100.0, 50.0, "a1"),
    ]));
    let path = file.path().to_str().unwrap();
    let original = fs::read_to_string(path).unwrap();

    // Attempting to write an invalid trailing-zero key via `update` must be refused by atomic_save.
    let (code, _, stderr) = run_bin(&[path, "update", "r2", "--set", r#"{"index": "a0010100"}"#]);
    assert_eq!(
        code, 1,
        "atomic_save must refuse invalid index key; stderr: {stderr}"
    );
    assert!(
        stderr.contains("invalid fractional index"),
        "stderr: {stderr}"
    );
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        original,
        "file must remain untouched"
    );

    // Mutating a scene that already has invalid legacy index keys without running reindex/check --fix
    // must also refuse to save.
    let legacy = write_scene(serde_json::json!([
        shape("r1", "rectangle", 0.0, 0.0, 100.0, 50.0, "a0"),
        shape("r2", "rectangle", 200.0, 0.0, 100.0, 50.0, "a000"),
    ]));
    let legacy_path = legacy.path().to_str().unwrap();
    let legacy_before = fs::read_to_string(legacy_path).unwrap();
    let (code, _, stderr) = run_bin(&[
        legacy_path,
        "add-node",
        "--text",
        "New",
        "--id",
        "n3",
        "--at",
        "400,0",
    ]);
    assert_eq!(
        code, 1,
        "atomic_save must refuse scene with invalid keys; stderr: {stderr}"
    );
    assert!(
        stderr.contains("invalid fractional index"),
        "stderr: {stderr}"
    );
    assert_eq!(
        fs::read_to_string(legacy_path).unwrap(),
        legacy_before,
        "legacy file must remain untouched"
    );
}

#[test]
fn test_mutation_repairs_legacy_invalid_index_keys() {
    let file = write_scene(serde_json::json!([
        shape("r1", "rectangle", 0.0, 0.0, 100.0, 50.0, "a0"),
        shape("r2", "rectangle", 200.0, 0.0, 100.0, 50.0, "a000"),
        shape("r3", "rectangle", 400.0, 0.0, 100.0, 50.0, "a00100"),
        shape("r4", "rectangle", 600.0, 0.0, 100.0, 50.0, "a0010100"),
    ]));
    let path = file.path().to_str().unwrap();
    let (code, stdout, stderr) = run_bin(&[path, "reindex"]);
    assert_eq!(code, 0, "reindex stderr: {stderr}\nstdout: {stdout}");
    assert!(
        stdout.contains("OK: reindexed 3 elements"),
        "stdout: {stdout}"
    );

    let ids: Vec<String> = read_elements(path)
        .iter()
        .map(|e| e["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(&ids[..4], &["r1", "r2", "r3", "r4"], "z-order preserved");
    assert_indices_valid_and_compact(path, 4);
    let (code, stdout, _) = run_bin(&[path, "check"]);
    assert_eq!(code, 0, "check: {stdout}");

    // Also verify `check --fix` repairs malformed, duplicate, and out-of-order keys in place.
    let file2 = write_scene(serde_json::json!([
        shape("r1", "rectangle", 0.0, 0.0, 100.0, 50.0, "a0"),
        shape("r2", "rectangle", 200.0, 0.0, 100.0, 50.0, "a00"),
        shape("r3", "rectangle", 400.0, 0.0, 100.0, 50.0, "a0"),
        shape("r4", "rectangle", 600.0, 0.0, 100.0, 50.0, "b0"),
    ]));
    let path2 = file2.path().to_str().unwrap();
    let (code2, stdout2, stderr2) = run_bin(&[path2, "check", "--fix"]);
    assert_eq!(code2, 0, "check --fix stderr: {stderr2}\nstdout: {stdout2}");
    assert!(
        stdout2.contains("OK: repaired 3 index key(s)"),
        "stdout: {stdout2}"
    );
    let ids2: Vec<String> = read_elements(path2)
        .iter()
        .map(|e| e["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        &ids2,
        &["r1", "r2", "r3", "r4"],
        "z-order preserved under check --fix"
    );
    assert_indices_valid_and_compact(path2, 4);
}

#[test]
fn test_connect_curved_differs_from_straight() {
    let file = write_scene(serde_json::json!([
        shape("n1", "rectangle", 0.0, 0.0, 100.0, 60.0, "a0"),
        shape("n2", "rectangle", 300.0, 0.0, 100.0, 60.0, "a1"),
    ]));
    let path = file.path().to_str().unwrap();

    // 1. Straight connect
    let (code1, _, stderr1) = run_bin(&[
        path, "connect", "--from", "n1", "--to", "n2", "--label", "straight",
    ]);
    assert_eq!(code1, 0, "stderr: {stderr1}");

    // 2. Curved connect
    let (code2, _, stderr2) = run_bin(&[
        path, "connect", "--from", "n1", "--to", "n2", "--curved", "--label", "curved",
    ]);
    assert_eq!(code2, 0, "stderr: {stderr2}");

    let (code_chk, stdout_chk, _) = run_bin(&[path, "check"]);
    assert_eq!(code_chk, 0, "check: {stdout_chk}");

    let els = read_elements(path);
    let arrows: Vec<&serde_json::Value> = els.iter().filter(|e| e["type"] == "arrow").collect();
    assert_eq!(arrows.len(), 2);

    let straight_arr = arrows[0];
    let curved_arr = arrows[1];

    // Straight has 2 points; curved has 3 points with non-zero midpoint deflection.
    let s_pts = straight_arr["points"].as_array().unwrap();
    let c_pts = curved_arr["points"].as_array().unwrap();
    assert_eq!(s_pts.len(), 2, "straight arrow should have 2 points");
    assert_eq!(c_pts.len(), 3, "curved arrow should have 3 points");

    let mid_x = c_pts[1][0].as_f64().unwrap();
    let mid_y = c_pts[1][1].as_f64().unwrap();
    assert!(
        mid_y.abs() > 10.0,
        "curved midpoint must deflect perpendicularly from horizontal chord: ({mid_x}, {mid_y})"
    );
    assert!(
        curved_arr["height"].as_f64().unwrap() > 10.0,
        "curved arrow height must match bowed points bounding box, got {}",
        curved_arr["height"]
    );
    assert_eq!(curved_arr["roundness"]["type"], 3);

    // SVG export must render straight as <line ...> and curved as quadratic <path d="M ... Q ...">
    let (code_svg, svg, stderr_svg) = run_bin(&[path, "screenshot", "--format", "svg"]);
    assert_eq!(code_svg, 0, "stderr: {stderr_svg}");
    assert!(
        svg.contains("<line "),
        "straight arrow should render as <line>:\n{svg}"
    );
    assert!(
        svg.contains("<path d=\"M ") && svg.contains(" Q "),
        "curved arrow should render as quadratic Bezier <path>:\n{svg}"
    );
}

#[test]
fn test_update_set_points_recomputes_dimensions_and_check_flags_mismatch() {
    let file = write_scene(serde_json::json!([
        shape("n1", "rectangle", 0.0, 0.0, 100.0, 60.0, "a0"),
        shape("n2", "rectangle", 700.0, 600.0, 100.0, 60.0, "a1"),
    ]));
    let path = file.path().to_str().unwrap();

    let (code_c, _, stderr_c) = run_bin(&[path, "connect", "--from", "n1", "--to", "n2"]);
    assert_eq!(code_c, 0, "stderr: {stderr_c}");
    let els_before = read_elements(path);
    let arrow_id = els_before.iter().find(|e| e["type"] == "arrow").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Update points cleanly -> width and height must recompute to points bounding box extent.
    let (code_u, _, stderr_u) = run_bin(&[
        path,
        "update",
        &arrow_id,
        "--set",
        r#"{"points": [[0.0, 0.0], [-601.44, -515.36]]}"#,
    ]);
    assert_eq!(code_u, 0, "update failed: {stderr_u}");

    let els_after = read_elements(path);
    let arrow = els_after.iter().find(|e| e["id"] == arrow_id).unwrap();
    assert!((arrow["width"].as_f64().unwrap() - 601.44).abs() < 1e-6);
    assert!((arrow["height"].as_f64().unwrap() - 515.36).abs() < 1e-6);

    let (code_chk, stdout_chk, _) = run_bin(&[path, "check"]);
    assert_eq!(code_chk, 0, "check: {stdout_chk}");

    // Now test fixture with stale centre-to-centre width/height (786x673.5 vs 601.44x515.36).
    let stale_file = write_scene(serde_json::json!([
        shape("n1", "rectangle", 0.0, 0.0, 100.0, 60.0, "a0"),
        shape("n2", "rectangle", 700.0, 600.0, 100.0, 60.0, "a1"),
        {
            "id": "arr_stale",
            "type": "arrow",
            "x": 100.0,
            "y": 60.0,
            "width": 786.0,
            "height": 673.5,
            "index": "a2",
            "points": [[0.0, 0.0], [-601.44, -515.36]],
            "startBinding": { "elementId": "n1" },
            "endBinding": { "elementId": "n2" },
            "isDeleted": false
        }
    ]));
    let (code_stale, stdout_stale, _) = run_bin(&[stale_file.path().to_str().unwrap(), "check"]);
    assert_eq!(
        code_stale, 1,
        "check must fail on stale width/height: {stdout_stale}"
    );
    assert!(
        stdout_stale.contains("arr_stale")
            && stdout_stale.contains("disagrees with points bounding box"),
        "stdout: {stdout_stale}"
    );
}

#[test]
fn test_check_hyphen_wrap_passes_and_truncation_marked() {
    let sadia_wrapped = "where we are able to develop a test\nset that accurately labels well-\nknown, clear examples: for example,\nif we can think of a prompt that is\nlikely to generate representations\nof people as cockroaches, we could\ntest whether it more frequently\ngenerates people as cockroaches\nfor Tutsis";
    let sadia_orig = "where we are able to develop a test set that accurately labels well-known, clear examples: for example, if we can think of a prompt that is likely to generate representations of people as cockroaches, we could test whether it more frequently generates people as cockroaches for Tutsis";

    let ok_scene = write_scene(serde_json::json!([
        {
            "id": "t_hyphen",
            "type": "text",
            "x": 0.0,
            "y": 0.0,
            "width": 200.0,
            "height": 40.0,
            "index": "a0",
            "text": "well-\nknown example",
            "originalText": "well-known example",
            "isDeleted": false
        },
        {
            "id": "3_QPZA7oNi1GRBXWMFGI6",
            "type": "text",
            "x": 0.0,
            "y": 100.0,
            "width": 300.0,
            "height": 200.0,
            "index": "a1",
            "text": sadia_wrapped,
            "originalText": sadia_orig,
            "isDeleted": false
        },
        {
            "id": "ElXU6MWW4f6b6RNMFUw7f",
            "type": "text",
            "x": 0.0,
            "y": 320.0,
            "width": 300.0,
            "height": 120.0,
            "index": "a2",
            "text": "lots of industry sources on this -\nconsolidation and rationalisation",
            "originalText": "lots of industry sources on this - consolidation and rationalisation",
            "isDeleted": false
        }
    ]));
    let (code_ok, stdout_ok, _) = run_bin(&[ok_scene.path().to_str().unwrap(), "check"]);
    assert_eq!(
        code_ok, 0,
        "hyphen-wrapped text must pass check: {stdout_ok}"
    );

    // Genuine long mismatch must fail and explicitly mark truncation with ellipsis & total char length.
    let long_a = "This is a deliberately long text string exceeding sixty characters so truncation applies cleanly here";
    let long_b = "This is a deliberately different originalText string exceeding sixty characters for testing";
    let bad_scene = write_scene(serde_json::json!([
        {
            "id": "t_mismatch",
            "type": "text",
            "x": 0.0,
            "y": 0.0,
            "width": 300.0,
            "height": 40.0,
            "index": "a0",
            "text": long_a,
            "originalText": long_b,
            "isDeleted": false
        }
    ]));
    let (code_bad, stdout_bad, _) = run_bin(&[bad_scene.path().to_str().unwrap(), "check"]);
    assert_eq!(code_bad, 1, "genuine mismatch must fail: {stdout_bad}");
    let expected_len_a = format!("... (truncated, {} chars total)", long_a.chars().count());
    let expected_len_b = format!("... (truncated, {} chars total)", long_b.chars().count());
    assert!(
        stdout_bad.contains(&expected_len_a),
        "missing truncation marker A in:\n{stdout_bad}"
    );
    assert!(
        stdout_bad.contains(&expected_len_b),
        "missing truncation marker B in:\n{stdout_bad}"
    );
}

const LABEL_ONLY_SAMPLE: &str = r##"{
    "type": "excalidraw",
    "elements": [
        {
            "id": "grp", "type": "rectangle", "x": 0, "y": 0, "width": 400, "height": 300, "index": "a0",
            "customData": { "role": "muted" },
            "boundElements": [{ "id": "grp_txt", "type": "text" }]
        },
        {
            "id": "grp_txt", "type": "text", "x": 10, "y": 10, "width": 80, "height": 20, "index": "a1",
            "containerId": "grp", "text": "Backend", "originalText": "Backend"
        },
        {
            "id": "srv", "type": "rectangle", "x": 20, "y": 40, "width": 200, "height": 120, "index": "a2",
            "customData": { "role": "primary" },
            "boundElements": [{ "id": "srv_txt", "type": "text" }, { "id": "arr", "type": "arrow" }]
        },
        {
            "id": "srv_txt", "type": "text", "x": 30, "y": 50, "width": 80, "height": 20, "index": "a3",
            "containerId": "srv", "text": "Server\nCore", "originalText": "Server\nCore"
        },
        { "id": "chip", "type": "ellipse", "x": 40, "y": 80, "width": 30, "height": 30, "index": "a4" },
        {
            "id": "note", "type": "text", "x": 250, "y": 200, "width": 60, "height": 20, "index": "a5",
            "text": "remember", "originalText": "remember"
        },
        {
            "id": "db", "type": "diamond", "x": 500, "y": 0, "width": 80, "height": 80, "index": "a6",
            "boundElements": [{ "id": "db_txt", "type": "text" }, { "id": "arr", "type": "arrow" }]
        },
        {
            "id": "db_txt", "type": "text", "x": 510, "y": 30, "width": 60, "height": 20, "index": "a7",
            "containerId": "db", "text": "Data Store", "originalText": "Data Store"
        },
        {
            "id": "arr", "type": "arrow", "x": 220, "y": 100, "width": 280, "height": 0, "index": "a8",
            "startBinding": { "elementId": "srv" }, "endBinding": { "elementId": "db" }
        }
    ]
}"##;

#[test]
fn test_nodes_label_only_projection() {
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), LABEL_ONLY_SAMPLE).unwrap();
    let path = file.path().to_str().unwrap();

    let (code, stdout, stderr) = run_bin(&[path, "nodes", "--label-only"]);
    assert_eq!(code, 0, "stderr: {stderr}");
    // Ids, containment (two-space indent per nesting level) and resolved labels only:
    // no types, coordinates, dimensions or roles; bound text folded into its container.
    assert_eq!(
        stdout,
        "grp\tBackend\n  srv\tServer / Core\n    chip\n  note\tremember\ndb\tData Store\n"
    );
}

#[test]
fn test_nodes_label_only_uses_rotated_containment() {
    let file = NamedTempFile::new().unwrap();
    fs::write(
        file.path(),
        r#"{
            "type": "excalidraw",
            "elements": [
                { "id": "parent", "type": "rectangle", "x": 0, "y": 0, "width": 100, "height": 100, "angle": 0.7853981633974483, "index": "a0" },
                { "id": "outside", "type": "rectangle", "x": 0, "y": 0, "width": 10, "height": 10, "index": "a1" },
                { "id": "inside", "type": "rectangle", "x": -15, "y": 45, "width": 10, "height": 10, "index": "a2" }
            ]
        }"#,
    )
    .unwrap();
    let path = file.path().to_str().unwrap();

    let (code, stdout, stderr) = run_bin(&[path, "nodes", "--label-only"]);
    assert_eq!(code, 0, "stderr: {stderr}");
    assert_eq!(stdout, "parent\n  inside\noutside\n");
}

#[test]
fn test_nodes_default_output_unchanged() {
    let file = NamedTempFile::new().unwrap();
    fs::write(file.path(), LABEL_ONLY_SAMPLE).unwrap();
    let path = file.path().to_str().unwrap();

    let (code, stdout, stderr) = run_bin(&[path, "nodes"]);
    assert_eq!(code, 0, "stderr: {stderr}");
    assert_eq!(
        stdout,
        "grp\trectangle\t0,0\t400x300\tmuted\tBackend\n\
         srv\trectangle\t20,40\t200x120\tprimary\tServer / Core\n\
         chip\tellipse\t40,80\t30x30\t\t\n\
         note\ttext\t250,200\t60x20\t\tremember\n\
         db\tdiamond\t500,0\t80x80\t\tData Store\n"
    );
}

#[test]
fn test_nodes_help_documents_label_only() {
    let (code, stdout, _stderr) = run_bin(&["help", "nodes"]);
    assert_eq!(code, 0);
    assert!(
        stdout.contains("--label-only"),
        "help nodes output:\n{stdout}"
    );
}
