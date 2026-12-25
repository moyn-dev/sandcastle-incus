//! What a transcript must never show a browser: one case for each shape `redact` knows, and the
//! text around it that must survive.

use app::actions::redact::{Redactor, redact};
use app::actions::sessions::follow;
use app::actions::transcript::EntryKind;

/// `(what, input, expected)`. Each secret in an input must be gone from the output.
const CASES: &[(&str, &str, &str)] = &[
    (
        "jot automation token",
        "use jot_at_abc-12.random_secret_here",
        "use [secret]",
    ),
    (
        "GitHub personal token",
        "push with ghp_0123456789abcdefghijABCDEFGHIJ0123 now",
        "push with [secret] now",
    ),
    (
        "GitHub user-to-server token",
        "GH_TOKEN is ghu_ZYXWVUTSRQPONMLKJIHGFEDCBA9876543210",
        "GH_TOKEN is [secret]",
    ),
    (
        "GitHub refresh token",
        "ghr_1111111111222222222233333333334444444444 renewed",
        "[secret] renewed",
    ),
    (
        "GitHub installation token, which a Box holds",
        "GH_TOKEN=ghs_16C7e42F292c6912E7710c838347Ae178B4a git push",
        "GH_TOKEN=[secret] git push",
    ),
    (
        "GitHub installation token in the stateless format, whole",
        "GH_TOKEN is ghs_9001_eyJhbGciOiJSUzI1NiIsInR5cCI6IkpXVCJ9.eyJpc3MiOiI5MDAxIiwiaW5zdCI6Nzd9.c2lnbmF0dXJl-_0aZc2lnbmF0dXJl-_0aZ and more",
        "GH_TOKEN is [secret] and more",
    ),
    (
        "the same token glued to a word and in JSON",
        r#"{"out":"xghs_9001_eyJhbGciOiJSUzI1NiIsInR5cCI6IkpXVCJ9.eyJpc3MiOiI5MDAxIiwiaW5zdCI6Nzd9.c2lnbmF0dXJl-_0aZ\n"}"#,
        r#"{"out":"x[secret]\n"}"#,
    ),
    (
        "GitHub installation token with the rest of base64 in it, whole",
        "GH_TOKEN is ghs_9001_abcDEF0123+abcDEF0123/abcDEF0123== and more",
        "GH_TOKEN is [secret] and more",
    ),
    (
        "a Box's renewal secret",
        "GH_RENEWAL_SECRET=kitchen_box_0123456789abcdefghijABCDEFGHIJ0123456789",
        "GH_RENEWAL_SECRET=[secret]",
    ),
    (
        "a Link Box's read secret",
        "secret kitchen_read_0123456789abcdefghijABCDEFGHIJ0123456789 sent",
        "secret [secret] sent",
    ),
    (
        "GitHub fine-grained token",
        "github_pat_11AAAAAAA0abcdefghij_klmnopqrstuvwxyz0123456789",
        "[secret]",
    ),
    (
        "Anthropic key",
        "key sk-ant-api03-abcdefghijklmnopqrstuvwxyz012345-AAAA",
        "key [secret]",
    ),
    (
        "OpenAI project key",
        "sk-proj-abcdefghijklmnopqrstuvwxyz0123456789",
        "[secret]",
    ),
    ("Google key", "AIzaSyA-abcdefghijklmnopqrstuvwxyz012345", "[secret]"),
    (
        "bearer header",
        "curl -H 'Authorization: Bearer abc.def-ghi_jkl~mno+pqr/stu=' https://x",
        "curl -H 'Authorization: Bearer [secret]' https://x",
    ),
    (
        "basic header",
        "Authorization: Basic dXNlcjpwYXNzd29yZDEyMzQ1Ng==",
        "Authorization: Basic [secret]",
    ),
    (
        "Kitchen pairing link in the browser",
        "Pairing URL: http://0.0.0.0:3773/pair#token=pA1r-iNg_t0ken",
        "Pairing URL: http://0.0.0.0:3773/pair#token=[secret]",
    ),
    (
        "Kitchen pairing link for the app",
        "App link: t3code://pair?token=pA1r-iNg_t0ken&host=x",
        "App link: t3code://pair?token=[secret]&host=x",
    ),
    (
        "Kitchen refresh value in the Box's file",
        "GH_REFRESH_TOKEN=simulated_refresh_token",
        "GH_REFRESH_TOKEN=[secret]",
    ),
    (
        "Kitchen refresh value in its answer",
        "access_token=abcdef123456\nrefresh_token=zyxwvu987654\nexpires_at=1700000000",
        "access_token=[secret]\nrefresh_token=[secret]\nexpires_at=1700000000",
    ),
    (
        "secret in JSON",
        r#"{"client_secret": "s3cr3t-value", "max_tokens": 4096}"#,
        r#"{"client_secret": "[secret]", "max_tokens": 4096}"#,
    ),
    (
        "Kitchen encrypted value",
        "payload eyJpdiI6IkFBQUFBQUFBQUFBQUFBQUEiLCJ2YWx1ZSI6IkJCQkIifQ== done",
        "payload [secret] done",
    ),
    (
        "Laravel key",
        "APP_KEY=base64:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        "APP_KEY=[secret]",
    ),
    (
        "private key block",
        "before\n-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXk\n-----END OPENSSH PRIVATE KEY-----\nafter",
        "before\n[private key]\nafter",
    ),
    (
        "private key block cut off",
        "-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA",
        "[private key]",
    ),
    (
        "private address 10/8",
        "ssh dev@10.20.30.40 -p 22",
        "ssh dev@[private address] -p 22",
    ),
    (
        "private address 172.16/12",
        "gateway 172.31.255.1, not 172.32.0.1",
        "gateway [private address], not 172.32.0.1",
    ),
    (
        "private address 192.168/16",
        "http://192.168.1.7:3773/",
        "http://[private address]:3773/",
    ),
    (
        "Tailscale address",
        "tailnet 100.101.102.103 and public 100.200.1.1",
        "tailnet [private address] and public 100.200.1.1",
    ),
    (
        "link-local address",
        "169.254.169.254 metadata",
        "[private address] metadata",
    ),
    (
        "Tailscale IPv6 address",
        "fd7a:115c:a1e0::1234 answered",
        "[private address] answered",
    ),
    (
        "private addresses with zero-padded octets",
        "192.168.001.010 and 10.0.0.01, not 8.8.008.8",
        "[private address] and [private address], not 8.8.008.8",
    ),
    (
        "bearer token after a word character",
        "my_bearer abcdefghijklmnop0123 and Bearer:none",
        "my_bearer [secret] and Bearer:none",
    ),
    (
        "bearer token with URL escapes",
        "curl -H 'x: Bearer abcdefghijklmnopqr%2Bstuvwxyz%3D0123' https://x",
        "curl -H 'x: Bearer [secret]' https://x",
    ),
    (
        "X app-only key without its name",
        "export X=1; echo AAAAAAAAAAAAAAAAAAAAAInventedXKey0%2Bnot%2Freal%3Dfake0123 done",
        "export X=1; echo [secret] done",
    ),
    (
        "X app-only key glued to JSON",
        r#"{"k":"AAAAAAAAAAAAAAAAAAAAAInventedXKey0%2Bnot%2Freal%3Dfake0123"}"#,
        r#"{"k":"[secret]"}"#,
    ),
    (
        "X app-only key URL-decoded",
        "echo AAAAAAAAAAAAAAAAAAAAAInventedXKey0+not/real=fake0123 done",
        "echo [secret] done",
    ),
    (
        "bearer token after an escaped space or a plus",
        "?auth=Bearer%20abcdefghijklmnop0123&h=Bearer+abcdefghijklmnop0123",
        "?auth=Bearer%20[secret]&h=Bearer+[secret]",
    ),
    (
        "public addresses and versions stay",
        "8.8.8.8 and v10.2.3 and 1.10.0.5",
        "8.8.8.8 and v10.2.3 and 1.10.0.5",
    ),
    (
        "token after an escaped newline in a raw line",
        r"output\nsk-proj-abcdefghijklmnopqrstuvwxyz0123456789 and\t10.1.2.3",
        r"output\n[secret] and\t[private address]",
    ),
    (
        "Tailscale auth key",
        "TS_AUTHKEY=tskey-auth-kAbCdEf1CNTRL-0123456789abcdefghij",
        "TS_AUTHKEY=[secret]",
    ),
    (
        "token flag with a space",
        "sc-adm install --cloudflare-token Abcdefghij0123456789abcdefghij0123456789",
        "sc-adm install --cloudflare-token [secret]",
    ),
    (
        "password in a URL",
        "DATABASE_URL=postgres://app:S3cretPassw0rd@db.internal/app",
        "DATABASE_URL=postgres://app:[secret]@db.internal/app",
    ),
    (
        "curl user and password",
        "curl -u admin:hunter2hunter2 https://x",
        "curl -u admin:[secret] https://x",
    ),
    ("API key header", "X-Api-Key: abcdef0123456789", "X-Api-Key: [secret]"),
    (
        "token authorization header",
        "Authorization: token opaque0123456789",
        "Authorization: token [secret]",
    ),
    (
        "cookie header",
        "Cookie: laravel_session=abc123; XSRF-TOKEN=def",
        "Cookie: [secret]",
    ),
    (
        "GitLab and npm tokens",
        "glpat-0123456789abcdefghij npm_0123456789abcdefghijklmnopqrstuv",
        "[secret] [secret]",
    ),
    (
        "quoted password with spaces",
        r#"PASSWORD='p@ss word 1234' and "password": "correct horse battery staple""#,
        r#"PASSWORD='[secret]' and "password": "[secret]""#,
    ),
    (
        "Anthropic key glued to a word",
        "KEY_sk-ant-api03-abcdefghijklmnopqrstuvwxyz",
        "KEY_[secret]",
    ),
    (
        "percent-encoded pairing link",
        "next=%2Fpair%23token%3DpA1r-iNg_t0ken",
        "next=%2Fpair%23token%3D[secret]",
    ),
    (
        "private address in a host name and a tailnet name",
        "ip-10-0-0-5.ec2.internal and box.tail1234.ts.net",
        "[private address].ec2.internal and [private address]",
    ),
    (
        "code stays",
        "Token::new(value); token: string; password: String, a basic src/components/Foo.tsx change",
        "Token::new(value); token: string; password: String, a basic src/components/Foo.tsx change",
    ),
    (
        "prose stays",
        "The token budget was 4096 tokens; a password reset is needed.",
        "The token budget was 4096 tokens; a password reset is needed.",
    ),
];

#[test]
fn every_shape_is_redacted_and_the_text_around_it_stays() {
    for (what, input, expected) in CASES {
        assert_eq!(redact(input), *expected, "{what}");
    }
}

#[test]
fn a_token_the_transcript_clips_is_still_redacted() {
    // The parser clips a tool result at 4000 characters. A token cut there has lost its shape,
    // so the line is redacted before it is parsed.
    let token = "ghp_0123456789abcdefghijABCDEFGHIJ0123";
    let text = format!("{}{token}", "x".repeat(3990));
    let line = serde_json::json!({
        "type": "user",
        "timestamp": "2026-12-04T10:00:00Z",
        "message": { "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": text }] },
    })
    .to_string();

    let entries = Redactor::shapes().entries(&line);
    assert_eq!(entries.len(), 1);
    assert!(!entries[0].text.contains("ghp_0123"), "{}", entries[0].text);
}

#[test]
fn a_token_escaped_in_json_is_redacted_once_decoded() {
    let line = r#"{"type":"assistant","timestamp":"2026-12-04T10:00:00Z","message":{"content":"set GH_TOKEN=\"abcdefghij0123\" and ghp_0123456789abcdefghijABCDEFGHIJ0123"}}"#;

    let entries = Redactor::shapes().entries(line);
    assert_eq!(entries[0].kind, EntryKind::Reply);
    assert_eq!(entries[0].text, r#"set GH_TOKEN="[secret]" and [secret]"#);
}

#[test]
fn a_token_split_across_two_reads_is_shown_only_whole_and_redacted() {
    let token = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz012345";
    let line = format!(
        "{}\n",
        serde_json::json!({
            "type": "assistant",
            "timestamp": "2026-12-04T10:00:00Z",
            "message": { "content": format!("the key is {token}") },
        })
    );
    let cut = line.find("abcdefghij").unwrap();

    let first = follow(&Redactor::shapes(), &line.as_bytes()[..cut], 0, true, false);
    assert!(first.entries.is_empty());
    assert_eq!(first.to, 0, "an unfinished record waits");

    let second = follow(&Redactor::shapes(), line.as_bytes(), first.to, true, false);
    assert_eq!(second.entries.len(), 1);
    assert_eq!(second.entries[0].text, "the key is [secret]");
    assert_eq!(second.to, line.len() as u64);
}

#[test]
fn a_read_that_starts_inside_a_record_shows_nothing_of_it() {
    let half = r#"y","message":{"content":"ghp_0123456789abcdefghijABCDEFGHIJ0123"}}"#;
    let whole = r#"{"type":"user","timestamp":"t","message":{"content":"hello"}}"#;
    let bytes = format!("{half}\n{whole}\n");

    let followed = follow(&Redactor::shapes(), bytes.as_bytes(), 100, false, false);
    assert_eq!(followed.entries.len(), 1);
    assert_eq!(followed.entries[0].text, "hello");
    assert_eq!(followed.to, 100 + bytes.len() as u64);
}

#[test]
fn a_record_longer_than_a_read_is_passed_over() {
    let long = format!("{{\"type\":\"user\",\"message\":{{\"content\":\"{}", "a".repeat(100));

    let first = follow(&Redactor::shapes(), long.as_bytes(), 0, true, true);
    assert!(first.entries.is_empty());
    assert_eq!(first.passed_over, 1);
    assert_eq!(first.to, long.len() as u64, "the next read goes on past it");

    let rest = "aaaa\"}}\n{\"type\":\"user\",\"message\":{\"content\":\"next\"}}\n";
    let second = follow(&Redactor::shapes(), rest.as_bytes(), first.to, false, false);
    assert_eq!(second.entries.len(), 1);
    assert_eq!(second.entries[0].text, "next");
}

#[test]
fn a_tool_input_shown_as_json_is_redacted() {
    let line = serde_json::json!({
        "type": "assistant",
        "timestamp": "2026-12-04T10:00:00Z",
        "message": { "content": [{ "type": "tool_use", "id": "t1", "name": "TodoWrite", "input": {
            "todos": [{ "content": "rotate\nsk-ant-api03-AbCdEfGhIjKlMnOpQrStUvWxYz0123456789 on\t100.64.0.7" }],
        } }] },
    })
    .to_string();

    let entries = Redactor::shapes().entries(&line);
    assert_eq!(entries.len(), 1);
    assert!(!entries[0].text.contains("sk-ant"), "{}", entries[0].text);
    assert!(!entries[0].text.contains("100.64"), "{}", entries[0].text);
}

#[test]
fn a_token_at_the_clip_after_a_newline_is_still_redacted() {
    let text = format!("{}\nsk-proj-abcdefghijklmnopqrstuvwxyz0123456789", "x".repeat(3988));
    let line = serde_json::json!({
        "type": "user",
        "timestamp": "2026-12-04T10:00:00Z",
        "message": { "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": text }] },
    })
    .to_string();

    let entries = Redactor::shapes().entries(&line);
    assert!(!entries[0].text.contains("sk-pro"), "{}", entries[0].text);
}

#[test]
fn a_record_is_not_lost_to_redaction() {
    let lines = [
        r#"{"type":"assistant","timestamp":"t","message":{"content":"grep '-----BEGIN RSA PRIVATE KEY-----' -r ."}}"#,
        r#"{"type":"assistant","timestamp":"t","token":12345678,"message":{"content":"still here"}}"#,
    ];
    for line in lines {
        assert_eq!(Redactor::shapes().entries(line).len(), 1, "{line}");
    }
}

#[test]
fn a_record_after_a_passed_over_one_gets_its_own_read() {
    // The tail of a record passed over, its end, then the start of a record shorter than a read.
    let bytes = format!(
        "{}\n{{\"type\":\"user\",\"message\":{{\"content\":\"{}",
        "a".repeat(50),
        "b".repeat(100)
    );

    let followed = follow(&Redactor::shapes(), bytes.as_bytes(), 1000, false, true);
    assert_eq!(followed.passed_over, 0);
    assert_eq!(followed.to, 1051, "the next read starts at the next record");
}

/// #296: a value the Kitchen holds is removed whatever its shape: whole, by line, and as JSON
/// writes it. A value too short to be a secret is left alone, and so is everything around it.
#[test]
fn a_known_value_is_removed_whole_by_line_and_as_json_writes_it() {
    let key = "line one of a key\nline two of a key";
    let known = Redactor::knowing(["quoted \"value\" here", key, "1", "short"].map(str::to_owned));

    assert_eq!(known.text("issue 1 is short"), "issue 1 is short");
    assert_eq!(
        known.text("only line two of a key was printed"),
        "only [secret] was printed"
    );

    // A tool's input is JSON inside the line's JSON, so the value stands there escaped twice.
    let input =
        serde_json::json!({ "command": format!("echo quoted \"value\" here && cat <<K\n{key}\nK") }).to_string();
    let line = serde_json::json!({ "type": "assistant", "message": { "content": [
        { "type": "text", "text": format!("the key is\n{key}") },
        { "type": "tool_use", "name": "Bash", "input": { "command": input } },
    ] } })
    .to_string();
    let entries = known.entries(&line);
    let shown = serde_json::to_string(&entries).unwrap();

    assert_eq!(entries[0].text, "the key is\n[secret]");
    assert!(!shown.contains("of a key"), "{shown}");
    assert!(!shown.contains("value"), "{shown}");
}

/// Two known values that overlap in the text are both gone: neither is found only after the
/// other was cut out. Values that touch become one `[secret]`.
#[test]
fn known_values_that_overlap_in_the_text_are_both_removed() {
    let known = Redactor::knowing(["AAAABBBBCCCC", "CCCCDDDDEEEE", "FFFFGGGG"].map(str::to_owned));

    assert_eq!(known.text("x AAAABBBBCCCCDDDDEEEE y"), "x [secret] y");
    assert_eq!(known.text("x AAAABBBBCCCCFFFFGGGG y"), "x [secret] y");
    assert_eq!(known.text("x AAAABBBBCCCC, FFFFGGGG y"), "x [secret], [secret] y");
}

/// A known value in a URL is percent-encoded, with upper or lower case hex and a space as `%20`
/// or `+`, by the rules of the encoders a Box is likely to run. Base64 of a value is not
/// recognised: no test here claims it.
#[test]
fn a_known_value_is_removed_as_a_url_spells_it() {
    let known = Redactor::knowing(["p@ss word/with+signs=!".to_owned()]);

    for spelled in [
        // RFC 3986 unreserved characters only (Python `quote(safe="")`, Go `PathEscape`).
        "p%40ss%20word%2Fwith%2Bsigns%3D%21",
        "p%40ss%20word%2fwith%2bsigns%3d%21",
        // A query (Go `QueryEscape`, Python `quote_plus`).
        "p%40ss+word%2Fwith%2Bsigns%3D%21",
        // JavaScript's `encodeURIComponent` keeps `!`.
        "p%40ss%20word%2Fwith%2Bsigns%3D!",
        // Python's `quote` keeps `/`.
        "p%40ss%20word/with%2Bsigns%3D%21",
    ] {
        assert_eq!(
            known.text(&format!("open https://example.dev/hook/{spelled}/done")),
            "open https://example.dev/hook/[secret]/done",
            "{spelled}"
        );
    }
}

/// Not a test: the cost of redacting the most a page shows, for `implementation-notes.md`. Run
/// with `cargo test --release --test redaction -- --ignored --nocapture the_cost`.
#[test]
#[ignore = "a measurement, not a test"]
fn the_cost_of_redacting_the_longest_transcript_a_page_shows() {
    use std::time::Instant;

    let values: Vec<String> = (0..97)
        .map(|n| format!("known-value-{n:03}-with \"quotes\" and\ta tab {}", "z".repeat(n % 13)))
        .collect();
    let words = "The agent read the file and ran the tests, then wrote src/actions/redact.rs again. ";
    let mut transcript = String::new();
    let mut n = 0;
    while transcript.len() < 8_000_000 {
        let mut text = words.repeat(24);
        if n % 50 == 0 {
            text.push_str(&values[n / 50 % values.len()]);
        }
        let line = serde_json::json!({
            "type": "assistant",
            "timestamp": "2026-12-04T10:00:00Z",
            "message": { "content": [{ "type": "text", "text": text }] },
        });
        transcript.push_str(&line.to_string());
        transcript.push('\n');
        n += 1;
    }

    for round in 0..7 {
        let started = Instant::now();
        let known = Redactor::knowing(values.clone());
        let built = started.elapsed();

        let mut times = Vec::new();
        for redactor in [&known, &Redactor::shapes()] {
            let started = Instant::now();
            let entries: Vec<_> = transcript.lines().flat_map(|line| redactor.entries(line)).collect();
            let took = started.elapsed();
            let secrets: usize = entries.iter().map(|entry| entry.text.matches("[secret]").count()).sum();
            times.push((took, entries.len(), secrets));
        }
        println!(
            "round {round}: {} bytes, {n} lines; build {built:?}; with 97 values {:?} ({} entries, {} [secret]); \
             shapes alone {:?} ({} entries, {} [secret])",
            transcript.len(),
            times[0].0,
            times[0].1,
            times[0].2,
            times[1].0,
            times[1].1,
            times[1].2,
        );
    }
}
