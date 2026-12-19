-- T3's statev2.sqlite with one thread per provider T3 0.1.13 names: claudeAgent, codex and
-- antigravity (agy). A test that wants fewer providers deletes the other threads' rows.
CREATE TABLE orchestration_v2_projection_threads (
  thread_id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  default_provider TEXT NOT NULL
);
INSERT INTO orchestration_v2_projection_threads VALUES
 ('thr-claude', 'Fix the build', 'claudeAgent'),
 ('thr-codex', 'Review the diff', 'codex'),
 ('thr-agy', 'Write the docs', 'antigravity');
CREATE TABLE orchestration_v2_projection_turn_items (
  turn_item_id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL,
  type TEXT NOT NULL,
  status TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  payload_json TEXT NOT NULL
);
INSERT INTO orchestration_v2_projection_turn_items VALUES
 ('c1', 'thr-claude', 'user_message', 'completed', '2026-12-19T10:00:00.000Z', '{"createdBy":"user","text":"Fix the build"}'),
 ('c2', 'thr-claude', 'command_execution', 'completed', '2026-12-19T10:00:01.000Z', '{"input":"cargo test"}'),
 ('x1', 'thr-codex', 'user_message', 'completed', '2026-12-19T10:01:00.000Z', '{"createdBy":"user","text":"Review the diff"}'),
 ('x2', 'thr-codex', 'command_execution', 'failed', '2026-12-19T10:01:01.000Z', '{"input":"cargo clippy"}'),
 ('x3', 'thr-codex', 'command_execution', 'completed', '2026-12-19T10:01:02.000Z', '{"input":"git diff"}'),
 ('a1', 'thr-agy', 'user_message', 'completed', '2026-12-19T10:02:00.000Z', '{"createdBy":"user","text":"Write the docs"}'),
 ('a2', 'thr-agy', 'file_change', 'completed', '2026-12-19T10:02:01.000Z', '{"fileName":"/work/docs/usage.md"}');
