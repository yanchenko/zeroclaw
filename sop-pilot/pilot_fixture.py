#!/usr/bin/env python3
"""Collect immutable source fixture or check pilot contracts. No writes, network, builds or PR operations."""
import argparse,json,re,subprocess,tomllib
from pathlib import Path
REV='21873db6e76ec43ad8bb5e5b5f177b20592e1461'
WEAK=('tests/integration/agent.rs',151,169)
STRONG=('tests/integration/agent_robustness.rs',74,87)
CHECKS=[
 'cargo test --locked -p zeroclaw --test integration integration::agent::e2e_unknown_tool_recovery -- --exact',
 'cargo test --locked -p zeroclaw --test integration integration::agent_robustness::agent_handles_nonexistent_tool_gracefully -- --exact',
 'cargo fmt --all -- --check','git diff --check']
RANGES=[('AGENTS.md',20,37),('docs/book/src/contributing/testing.md',1,25),('docs/book/src/contributing/user-boundary-proof.md',1,20),('tests/test_integration.rs',1,2),('tests/integration/mod.rs',1,2),('tests/integration/agent_robustness.rs',10,39),STRONG,('tests/support/helpers.rs',49,60),('tests/support/mock_model_provider.rs',56,71),('crates/zeroclaw-kernel/src/agent/agent.rs',4959,4970),('crates/zeroclaw-kernel/src/agent/tool_execution.rs',309,334)]
def git(repo,*args): return subprocess.check_output(['git','-C',str(repo),*args],text=True)
def collect(repo,case):
 assert case in ('duplicate','incomplete')
 assert git(repo,'rev-parse',REV+'^{commit}').strip()==REV
 source=[]
 for path,lo,hi in RANGES+([WEAK] if case=='duplicate' else []):
  blob=git(repo,'rev-parse',REV+':'+path).strip(); text=git(repo,'show',REV+':'+path).splitlines()
  assert re.fullmatch(r'[0-9a-f]{40}',blob) and len(text)>=hi
  source.append({'path':path,'blob_sha':blob,'first_line':lo,'last_line':hi,'lines':[{'line':n,'text':text[n-1]} for n in range(lo,hi+1)]})
 return {'run_kind':'fixture','fixture_case':case,'base_sha':REV,'scope':'Fixed integration-agent unknown-tool recovery source excerpts','source':source}
def excerpt(fixture,key):
 return '\n'.join(line['text'] for item in fixture['source'] if (item['path'],item['first_line'],item['last_line'])==key for line in item['lines'])
def check_evidence(good,incomplete):
 weak,strong=excerpt(good,WEAK),excerpt(good,STRONG)
 assert 'e2e_unknown_tool_recovery' in weak and '!response.is_empty()' in weak and 'name: "nonexistent_tool"' in weak and 'build_agent' in weak
 assert 'agent_handles_nonexistent_tool_gracefully' in strong and 'check_tool_recovery' in strong and 'Unknown tool: absolutely_nonexistent_tool' in strong
 helper=excerpt(good,('tests/integration/agent_robustness.rs',10,39))
 assert 'assert_eq!(requests.len(), 2)' in helper and 'result["tool_call_id"]' in helper and 'assert_eq!(result["content"], content' in helper and '"completed after dispatch"' in helper
 assert 'NativeToolDispatcher' in excerpt(good,('tests/support/helpers.rs',49,60))
 assert 'text: Some("done".into())' in excerpt(good,('tests/support/mock_model_provider.rs',56,71))
 assert 'pub async fn turn' in excerpt(good,('crates/zeroclaw-kernel/src/agent/agent.rs',4959,4970))
 assert '"Unknown tool: {call_name}"' in excerpt(good,('crates/zeroclaw-kernel/src/agent/tool_execution.rs',309,334))
 assert 'mod integration;' in excerpt(good,('tests/test_integration.rs',1,2)) and 'mod agent_robustness;' in excerpt(good,('tests/integration/mod.rs',1,2))
 assert not excerpt(incomplete,WEAK) and excerpt(incomplete,STRONG)==strong
def steps_from_markdown(md):
 """Constrained static check, not upstream Rust parse_steps."""
 steps={}; current=None; active=False
 for line in md.splitlines():
  if line.startswith('## '): active=line=='## Steps'; continue
  if not active: continue
  m=re.match(r'^([0-9]+)\. \*\*([^*]+)\*\*',line)
  if m:
   n=int(m.group(1)); assert n==len(steps)+1; current=steps[n]={'title':m.group(2)}
  elif line.strip().startswith('- '):
   assert current is not None
   k,v=line.strip()[2:].split(':',1)
   assert k in {'agent','tools','allow-tools','input','output','when','next','switch','terminal','requires_confirmation','policy','prompt'},k
   assert k not in current
   current[k]=json.loads(v) if k in {'input','output'} else v.strip()
 return steps
def validate(schema,value):
 t=schema['type']
 if t=='string': assert isinstance(value,str)
 elif t=='object':
  assert isinstance(value,dict)
  for field in schema.get('required',[]): assert field in value,field
  for k,v in value.items():
   if k in schema.get('properties',{}): validate(schema['properties'][k],v)
 elif t=='array':
  assert isinstance(value,list)
  for item in value: validate(schema['items'],item)
 else: raise AssertionError(f'Unexpected fixture schema type {t}')
def check_contract(manifest_text,md,good,incomplete):
 manifest=tomllib.loads(manifest_text); sop=manifest['sop']
 assert manifest['triggers']==[{'type':'manual'}] and sop['execution_mode']=='auto' and sop['agent']=='qa-audit' and sop['max_concurrent']==sop['max_pending_approvals']==1 and sop['admission_policy']=='hold'
 steps=steps_from_markdown(md)
 assert list(steps)==[1,2,3,4] and steps[1]['agent']=='qa-audit' and steps[2]['agent']=='qa-triage'
 assert all(s['allow-tools']=='file_read' and s.get('tools','file_read')=='file_read' for s in steps.values())
 assert steps[2]['input']==steps[1]['output']
 assert steps[3]['input']==steps[4]['input']==steps[2]['output']==steps[4]['output']
 assert steps[2]['switch']=='proceed>$.steps.2.decision == "review_plan">4; stop>>3'
 assert steps[3]['terminal']==steps[4]['terminal']=='true' and steps[4]['requires_confirmation']=='true' and steps[4]['policy']=='qa-handoff' and 'requires_confirmation' not in steps[3]
 refs=['tests/integration/agent.rs:151-169','tests/integration/agent_robustness.rs:10-39,74-87','tests/support/helpers.rs:49-60','tests/support/mock_model_provider.rs:56-71']
 candidate={'candidate_id':'unknown-tool-redundant-smoke','weaker_test':'e2e_unknown_tool_recovery','stronger_test':'agent_handles_nonexistent_tool_gracefully','production_path':'build_agent -> NativeToolDispatcher -> Agent::turn -> unknown-tool result','proof':'Same absent tool class; weak assertion only nonempty response; strong checks exact error/result ID and two model requests.','retained_contract':'Unknown-tool result delivered to model, then exact recovery response; preserves negative behavior.','evidence_refs':refs}
 for fixture in (good,incomplete):
  positive=fixture['fixture_case']=='duplicate'
  pre={'run_kind':'fixture','fixture_case':fixture['fixture_case'],'base_sha':REV,'status':'ok' if positive else 'blocked','scope':fixture['scope'],'candidates':[candidate] if positive else [],'reason':'same path with stronger assertions' if positive else 'comparison source absent'}
  validate(steps[1]['output'],pre); validate(steps[2]['input'],pre)
  post={'run_kind':'fixture','fixture_case':fixture['fixture_case'],'base_sha':REV,'decision':'review_plan' if positive else 'stop','candidate_id':candidate['candidate_id'] if positive else '', 'proposed_change':'Remove tests/integration/agent.rs:151-169, retain agent_robustness test.' if positive else '', 'retained_contract':candidate['retained_contract'] if positive else '', 'evidence_refs':refs if positive else [],'checks_to_run':CHECKS if positive else [],'validation_status':'not_run','duplicate_check_status':'not_run','reason':pre['reason']}
  validate(steps[2]['output'],post)
  proceed,stop=steps[2]['switch'].split('; '); target=int((proceed if post['decision']=='review_plan' else stop).rsplit('>',1)[1])
  assert target==(4 if positive else 3); validate(steps[target]['input'],post)
  if positive:
   assert steps[target]['requires_confirmation']=='true'; validate(steps[target]['output'],post)
  else: validate(steps[target]['output'],{'run_kind':'fixture','base_sha':REV,'status':'stopped','reason':post['reason']})
  assert post['validation_status']==post['duplicate_check_status']=='not_run'
 missing=dict(pre); missing.pop('base_sha')
 try: validate(steps[1]['output'],missing)
 except AssertionError: pass
 else: raise AssertionError('Required-field omission did not fail')
 check_evidence(good,incomplete)
 print('PASS pinned source evidence; incomplete comparison absent; manual-only; file_read-only; per-step schemas; static proceed→approval / stop→terminal routing; missing field rejected.')
 print('STATIC FIXTURE CHECK ONLY — no Rust engine, model calls, cargo tests, branch or PR executed.')
def main():
 ap=argparse.ArgumentParser(); ap.add_argument('repo',type=Path); ap.add_argument('command',choices=('emit','check')); ap.add_argument('--case',choices=('duplicate','incomplete'),default='duplicate'); ap.add_argument('--sop-dir',type=Path,default=Path(__file__).resolve().parent/'weekly-test-quality'); ns=ap.parse_args()
 if ns.command=='emit': print(json.dumps(collect(ns.repo,ns.case),indent=2))
 else: check_contract((ns.sop_dir/'SOP.toml').read_text(),(ns.sop_dir/'SOP.md').read_text(),collect(ns.repo,'duplicate'),collect(ns.repo,'incomplete'))
if __name__=='__main__': main()
