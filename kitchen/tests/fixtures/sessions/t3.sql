-- The tables of T3's statev2.sqlite that the session index reads, with the columns it uses.
CREATE TABLE orchestration_v2_projection_threads (
  thread_id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  default_provider TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  payload_json TEXT NOT NULL
);
INSERT INTO orchestration_v2_projection_threads VALUES
 ('thr-a', 'Review the diff', 'codex', '2026-12-16T19:00:00.000Z', '2026-12-16T19:00:09.000Z',
  '{"modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"lineage":{"parentThreadId":null}}'),
 ('thr-sub', 'Look for tests', 'claudeAgent', '2026-12-16T19:00:03.000Z', '2026-12-16T19:00:05.000Z',
  '{"modelSelection":{"instanceId":"claudeAgent","model":"claude-opus-5-5"},"lineage":{"parentThreadId":"thr-a"}}');
CREATE TABLE orchestration_v2_projection_turn_items (
  turn_item_id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL,
  ordinal INTEGER NOT NULL,
  type TEXT NOT NULL,
  status TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  payload_json TEXT NOT NULL
);
INSERT INTO orchestration_v2_projection_turn_items VALUES
 ('i01', 'thr-a', 1, 'user_message', 'completed', '2026-12-16T19:00:00.000Z', '{"createdBy":"user","text":"Review the diff with T3SECRETVALUE42 in mind"}'),
 ('i02', 'thr-a', 2, 'reasoning', 'completed', '2026-12-16T19:00:01.000Z', '{"text":"Reading."}'),
 ('i03', 'thr-a', 3, 'command_execution', 'failed', '2026-12-16T19:00:02.000Z', '{"input":"git diff main","output":"fatal: bad revision"}'),
 ('i04', 'thr-a', 4, 'subagent', 'completed', '2026-12-16T19:00:06.000Z', '{"prompt":"Look for tests","childThreadId":"thr-sub"}'),
 ('i05', 'thr-a', 5, 'assistant_message', 'completed', '2026-12-16T19:00:09.000Z', '{"text":"The diff is fine."}'),
 ('i06', 'thr-sub', 1, 'user_message', 'completed', '2026-12-16T19:00:03.000Z', '{"createdBy":"user","text":"Look for tests"}'),
 ('i07', 'thr-sub', 2, 'dynamic_tool', 'completed', '2026-12-16T19:00:05.000Z', '{"toolName":"Grep","input":{"pattern":"#[test]"}}');
