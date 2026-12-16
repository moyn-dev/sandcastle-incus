-- The two tables of T3's statev2.sqlite that the script reads, with the columns it uses.
CREATE TABLE orchestration_v2_projection_threads (
  thread_id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  default_provider TEXT NOT NULL
);
INSERT INTO orchestration_v2_projection_threads VALUES
 ('thr-a', 'Fix the build', 'claudeAgent'),
 ('thr-b', 'Review the diff', 'codex');
CREATE TABLE orchestration_v2_projection_turn_items (
  turn_item_id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL,
  type TEXT NOT NULL,
  status TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  payload_json TEXT NOT NULL
);
-- thr-gone has no row in the threads table. i05's input carries a secret, which no key may show.
INSERT INTO orchestration_v2_projection_turn_items VALUES
 ('i01', 'thr-a', 'user_message', 'completed', '2026-12-16T19:00:00.000Z', '{"createdBy":"user","text":"\n  Fix   the failing test\nand open a pull request"}'),
 ('i02', 'thr-a', 'reasoning', 'completed', '2026-12-16T19:00:01.000Z', '{"text":"Thinking."}'),
 ('i03', 'thr-a', 'command_execution', 'completed', '2026-12-16T19:00:02.000Z', '{"input":"cargo test"}'),
 ('i04', 'thr-a', 'file_change', 'completed', '2026-12-16T19:00:03.000Z', '{"fileName":"/work/src/lib.rs"}'),
 ('i05', 'thr-a', 'dynamic_tool', 'failed', '2026-12-16T19:00:04.000Z', '{"toolName":"Read","input":{"file_path":"/work/missing.rs","token":"ghp_0123456789abcdefghijABCDEFGHIJ012345"}}'),
 ('i06', 'thr-b', 'subagent', 'completed', '2026-12-16T19:00:05.000Z', '{"prompt":"Review the diff\nthoroughly"}'),
 ('i07', 'thr-b', 'user_message', 'completed', '2026-12-16T19:00:06.000Z', '{"createdBy":"agent","text":"Review the diff\nthoroughly"}'),
 ('i08', 'thr-b', 'assistant_message', 'completed', '2026-12-16T19:00:07.000Z', '{"text":"Done."}'),
 ('i09', 'thr-b', 'checkpoint', 'completed', '2026-12-16T19:00:08.000Z', '{}'),
 ('i10', 'thr-b', 'notification', 'completed', '2026-12-16T19:00:09.000Z', '{}'),
 ('i11', 'thr-b', 'error', 'failed', '2026-12-16T19:00:10.000Z', '{}'),
 ('i12', 'thr-gone', 'command_execution', 'failed', '2026-12-16T19:00:11.000Z', '{"input":"cd /work &&\n  cargo   clippy --all-targets -- -D warnings"}'),
 ('i13', 'thr-gone', 'user_input_request', 'completed', '2026-12-16T19:00:12.000Z', '{}');
