# `sc kitchen job list` and `sc kitchen job show` against kitchen-mock (#302), as docs/e2e-sc2.md 33f has it. The
# jobs are those of the mock's Box ($MOCK_BOX, launched by alice in $MOCK_REPO), which this file does not change.
# shellcheck shell=bash

# The newest launch job of the mock's Box.
cli_job_launch() { cli_jobs "select max(id) from box_jobs where machine = '$MOCK_BOX' and kind = 'launch'"; }

cli_job_list() {
  cli_as alice
  local job
  job="$(cli_job_launch)"
  [ -n "$job" ] || fail "the Kitchen has no launch job for $MOCK_BOX; run the mock launch steps first"
  rc_of cli_sc jlist alice "kitchen job list --json"
  has "$out" "rc=0" "sc kitchen job list"
  # The list holds the newest jobs of everyone alice may see, those of the earlier steps too. So it is compared
  # with the page, job for job, and not with a count.
  local listed
  listed="$(cli_stdout "$out" | jq -c '[.running[], .past[] | .id]')"
  differs "$listed" "[]" "the jobs sc lists"
  github_signin alice alice >/dev/null
  rc_of browser "page alice /jobs | jq -c '[.props.running[], .props.past[] | .id]'"
  same "$out" "$listed" "the jobs sc lists and the page lists"
}
step cli-job-a "sc kitchen job list shows what the job list page shows" cli_job_list

cli_job_show() {
  cli_as alice
  local job
  job="$(cli_job_launch)"
  rc_of cli_sc jshow alice "kitchen job show $job --json"
  has "$out" "rc=0" "sc kitchen job show"
  same "$(cli_stdout "$out" | jq -c '{kind, machine, logged: (.lines | length > 0)}')" "{\"kind\":\"launch\",\"machine\":\"$MOCK_BOX\",\"logged\":true}" "the job and its log"
  local state
  state="$(cli_stdout "$out" | jq -r .state)"
  github_signin alice alice >/dev/null
  rc_of browser "page alice /jobs/$job | jq -r .props.job.state"
  same "$out" "$state" "the state the job page shows"
  rc_of cli_sc jfollow alice "kitchen job show $job --follow"
  has "$out" "rc=0" "sc kitchen job show --follow on an ended job"
  has "$out" "Box $MOCK_BOX is ready." "the end of a launch, said on stderr"
}
step cli-job-b "sc kitchen job show prints the job and its whole log, --follow to its end" cli_job_show

cli_job_reader() {
  cli_as bob
  local job
  job="$(cli_job_launch)"
  # bob reads the repository, so he sees alice's job, as on the page.
  rc_of cli_sc jbob bob "kitchen job show $job --json"
  has "$out" "rc=0" "a reader's sc kitchen job show"
  github_signin bob bob >/dev/null
  rc_of browser "code bob /jobs/$job"
  same "$out" 200 "the job page for a reader"
  # A job that bob may not see, or that does not exist, is refused the same way by both.
  rc_of cli_sc jnone bob "kitchen job show 999999"
  has "$out" "rc=1" "sc kitchen job show of no job"
  has "$out" "There is no such thing, or you may not see it." "the Kitchen's refusal"
  rc_of browser "code bob /jobs/999999"
  same "$out" 404 "the page refuses bob the same way"
}
step cli-job-c "a reader sees another person's job; no job is refused by sc and page alike" cli_job_reader
