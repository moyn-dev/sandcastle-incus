-- The one table of T3's statev2.sqlite that the script reads, with the columns it uses.
CREATE TABLE orchestration_v2_projection_turn_items (
  turn_item_id TEXT PRIMARY KEY,
  type TEXT NOT NULL,
  status TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  payload_json TEXT NOT NULL
);
INSERT INTO orchestration_v2_projection_turn_items VALUES
 ('i01', 'user_message', 'completed', '2026-12-16T19:00:00.000Z', '{"createdBy":"user","text":"\n  Fix   the failing test\nand open a pull request"}'),
 ('i02', 'reasoning', 'completed', '2026-12-16T19:00:01.000Z', '{"text":"Thinking."}'),
 ('i03', 'command_execution', 'completed', '2026-12-16T19:00:02.000Z', '{"input":"cargo test"}'),
 ('i04', 'file_change', 'completed', '2026-12-16T19:00:03.000Z', '{"fileName":"/work/src/lib.rs"}'),
 ('i05', 'dynamic_tool', 'failed', '2026-12-16T19:00:04.000Z', '{"toolName":"Read","input":{"file_path":"/work/missing.rs"}}'),
 ('i06', 'subagent', 'completed', '2026-12-16T19:00:05.000Z', '{"prompt":"Review the diff\nthoroughly"}'),
 ('i07', 'user_message', 'completed', '2026-12-16T19:00:06.000Z', '{"createdBy":"agent","text":"Review the diff\nthoroughly"}'),
 ('i08', 'assistant_message', 'completed', '2026-12-16T19:00:07.000Z', '{"text":"Done."}'),
 ('i09', 'checkpoint', 'completed', '2026-12-16T19:00:08.000Z', '{}'),
 ('i10', 'notification', 'completed', '2026-12-16T19:00:09.000Z', '{}'),
 ('i11', 'error', 'failed', '2026-12-16T19:00:10.000Z', '{}'),
 ('i12', 'command_execution', 'failed', '2026-12-16T19:00:11.000Z', '{"input":"cd /work &&\n  cargo   clippy --all-targets -- -D warnings"}'),
 ('i13', 'user_input_request', 'completed', '2026-12-16T19:00:12.000Z', '{}');
