import assert from 'node:assert/strict';
import test from 'node:test';
import React, { createElement } from 'react';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';

const stored = new Map([['zeroclaw_token', 'fixture-paired-device']]);
const storage = { getItem: (key: string) => stored.get(key) ?? null, setItem: (key: string, value: string) => stored.set(key,value), removeItem: (key: string) => stored.delete(key) };
const location = { protocol:'http:', host:'localhost:42617', hostname:'localhost', port:'42617', pathname:'/integrations', search:'' };
let intervalCallback: (() => void) | null = null;
const fakeWindow = Object.assign(new EventTarget(), { location, setTimeout, clearTimeout, setInterval: (tick: () => void) => { intervalCallback = tick; return 1; }, clearInterval: () => { intervalCallback = null; } });
Object.assign(globalThis, {React,window:fakeWindow,document:Object.assign(new EventTarget(), {visibilityState:'visible'}), location,localStorage:storage,sessionStorage:storage,IS_REACT_ACT_ENVIRONMENT:true});
const { TelegramAccountOnboarding } = await import('./TelegramAccountOnboarding.tsx');
const { default: BindChannelForm } = await import('./sections/BindChannelForm.tsx');

test('Bind identity prepares missing credentials inline without an agent, then shows login', async () => {
  const root='/api/telegram-account/onboarding';
  const json=(v:unknown)=>new Response(JSON.stringify(v),{headers:{'Content-Type':'application/json'}});
  const bodies:Array<{path:string;body:Record<string,unknown>}>=[]=[];
  let configured=false;
  globalThis.fetch=async(input,init)=>{
    const path=new URL(String(input),'http://localhost:42617').pathname;
    if(path===root+'/status') return json({phase:'idle',alias:null,setup_id:null,prompt:null,prompt_id:null,qr_matrix:null,candidate:null,verified_identity:null,chat_allowed:false});
    const body=JSON.parse(String(init?.body??'{}')); bodies.push({path,body});
    if(path===root+'/preview') return json({alias:'personal',native_library:'/trusted/libtdjson.so',native_digest:'a'.repeat(64),existing:false,resumable:false,saved_credentials:false,existing_api_id:null});
    if(path===root+'/credentials/status') return json({configured,api_id:configured?123:null,authenticated_checkpoint:false});
    if(path===root+'/credentials'){configured=true;return new Response(null,{status:204});}
    throw new Error('unexpected fixture route '+path);
  };
  const flush=async()=>{for(let i=0;i<5;i++) await new Promise<void>(resolve=>setImmediate(resolve));};
  let tree!:ReactTestRenderer;
  await act(async()=>{tree=create(createElement(BindChannelForm,{channelType:'telegram_account',alias:'personal'}));await flush();});
  assert.ok(tree.root.findAllByType('a').some(a=>a.props.href==='https://my.telegram.org'));
  assert.ok(tree.root.findAllByType('a').some(a=>a.props.href==='https://core.telegram.org/api/obtaining_api_id'));
  const input=(type:string)=>tree.root.findAllByType('input').find(n=>n.props.type===type)!;
  await act(async()=>{input('number').props.onChange({target:{value:'123'}});input('password').props.onChange({target:{value:'b'.repeat(32)}});});
  await act(async()=>{const form=tree.root.findByType('form');form.props.onSubmit({preventDefault(){}});form.props.onSubmit({preventDefault(){}});await flush();});
  assert.equal(bodies.filter(b=>b.path===root+'/credentials').length,1);
  assert.deepEqual(bodies.find(b=>b.path===root+'/credentials')!.body,{alias:'personal',trusted_library_digest:'a'.repeat(64),api_id:123,api_hash:'b'.repeat(32)});
  assert.deepEqual(tree.root.findAllByType('input').map(n=>n.props.type),['radio','radio']);
  assert.equal(tree.root.findAllByType('a').length,0);
  assert.deepEqual([...stored.values()],['fixture-paired-device']);
  await act(async()=>tree.unmount());
});

test('Bind identity only logs in and retains verified identity while Access selects peer separately', async () => {
  const root = '/api/telegram-account/onboarding';
  let phase = 'idle';
  let matrix = ['1' + '0'.repeat(20), ...Array.from({length:20}, () => '0'.repeat(21))];
  const bodies: Array<{path:string; body:Record<string,unknown>}> = [];
  const json = (value: unknown) => new Response(JSON.stringify(value), {headers:{'Content-Type':'application/json'}});
  globalThis.fetch = async (input,init) => {
    const path = new URL(String(input),'http://localhost:42617').pathname;
    if (path.startsWith(root)) assert.equal(init?.cache,'no-store');
    if (path === root + '/status') return json({phase, alias:phase === 'idle'?null:'personal', setup_id:phase === 'idle'?null:'setup2', qr_matrix:phase === 'qr'?matrix:null,
      prompt:phase==='login'?'password':null, prompt_id:phase==='login'?'prompt2':null, candidate:null, verified_identity:null, chat_allowed:false,
      authenticated_self_id:phase==='authenticated_unbound'?11:null});
    const body = JSON.parse(String(init?.body ?? '{}'));
    bodies.push({path,body});
    if (path === root+'/preview') return json({alias:'personal',native_library:'/trusted/libtdjson.so',native_digest:'a'.repeat(64),existing:false,resumable:false,saved_credentials:false,existing_api_id:null});
    if (path === root+'/credentials/status') return json({configured:true,api_id:123,authenticated_checkpoint:false});
    if (path === root+'/authenticate') { phase='qr'; return new Response(null,{status:204}); }
    if (path === root+'/answer') { phase='authenticated_unbound'; return new Response(null,{status:204}); }
    if (path === root+'/access') { phase='discovering_owner'; return new Response(null,{status:204}); }
    throw new Error('unexpected fixture route '+path);
  };
  const flush = async () => { for(let i=0;i<5;i++) await new Promise<void>(resolve=>setImmediate(resolve)); };
  let tree!: ReactTestRenderer;
  await act(async()=>{tree=create(createElement(BindChannelForm,{channelType:'telegram_account', alias:'personal'})); await flush();});
  const submit=async()=>act(async()=>{tree.root.findByType('form').props.onSubmit({preventDefault(){}}); await flush();});
  assert.deepEqual(tree.root.findAllByType('input').map(node=>node.props.type),['radio','radio']);
  assert.equal(JSON.stringify(tree.toJSON()).includes('SHA-256'),false);
  await submit();
  assert.deepEqual(bodies.find(b=>b.path===root+'/authenticate')!.body,{alias:'personal',trusted_library_digest:'a'.repeat(64),login_method:'qr'});
  assert.equal(tree.root.findByType('svg').props.viewBox,'0 0 29 29');
  matrix=['01'+'0'.repeat(19),...Array.from({length:20},()=> '0'.repeat(21))];
  await act(async()=>{intervalCallback?.(); await flush();});
  assert.equal(tree.root.findByType('path').props.d,'M5 4h1v1h-1z');
  phase='login';
  await act(async()=>{intervalCallback?.(); await flush();});
  assert.equal(tree.root.findAllByType('svg').length,0);
  await act(async()=>{tree.root.findByType('input').props.onChange({target:{value:'synthetic-secret'}});});
  await submit();
  assert.equal(phase,'authenticated_unbound');
  assert.equal(tree.root.findAllByType('input').length,0);
  assert.match(JSON.stringify(tree.toJSON()),/11/);
  assert.equal(bodies.some(b=>b.path===root+'/access'),false);
  await act(async()=>{tree.unmount(); tree=create(createElement(TelegramAccountOnboarding,{channelAlias:'personal',view:'access'})); await flush();});
  await act(async()=>{tree.root.findByType('input').props.onChange({target:{value:'42'}});});
  await submit();
  assert.deepEqual(bodies.find(b=>b.path===root+'/access')!.body,{setup_id:'setup2',owner_identity:'42'});
  assert.deepEqual([...stored.values()],['fixture-paired-device']);
  await act(async()=>tree.unmount());
});


test('a restored private binding enables Chat only after verification', async () => {
  const root = '/api/telegram-account/onboarding';
  let phase = 'confirm_owner';
  const calls: Array<{path:string;body:Record<string,unknown>}> = [];
  const json = (v:unknown) => new Response(JSON.stringify(v),{headers:{'Content-Type':'application/json'}});
  globalThis.fetch = async (input, init) => {
    const path = new URL(String(input),'http://localhost:42617').pathname;
    if (path === '/api/agents/available') return json({agents:[{alias:'agent',enabled:true}]});
    if (path === root+'/status') return json({
      phase,alias:'personal',setup_id:phase==='confirm_owner'?'setup-fixture':null,
      prompt:null,prompt_id:null,qr_matrix:null,candidate:{alias:'personal',agent:'agent',self_id:11,owner_id:42,owner_chat_id:42},
      verified_identity:'@owner_fixture',chat_allowed:phase==='connected',chat_consent_after_binding:phase==='confirm_owner'
    });
    assert.equal(init?.method,'POST');
    calls.push({path,body:JSON.parse(String(init.body))});
    if (path === root+'/confirm') phase='needs_consent';
    else if (path === root+'/consent') phase='connected';
    else assert.fail('unexpected request: '+path);
    return new Response(null,{status:204});
  };
  const flush=async()=>{for(let i=0;i<3;i++)await new Promise<void>(resolve=>setImmediate(resolve));};
  let tree!:ReactTestRenderer;
  await act(async()=>{tree=create(createElement(TelegramAccountOnboarding,{channelAlias:"personal",view:"access"}));await flush();});
  assert.equal(tree.root.findAllByType('input').length,0);
  await act(async()=>{tree.root.findAllByType('button').find(n=>n.children.includes('Finish setup'))!.props.onClick();await flush();});
  assert.deepEqual(calls,[{path:root+'/confirm',body:{setup_id:'setup-fixture',allow_chat:false}}]);
  await act(async()=>{intervalCallback?.();await flush();});
  const consent=tree.root.findAllByType('button').find(n=>n.props['aria-label']==='Enable chat')!;
  assert.equal(consent.props.disabled,false);
  await act(async()=>{consent.props.onClick();await flush();});
  assert.deepEqual(calls,[{path:root+'/confirm',body:{setup_id:'setup-fixture',allow_chat:false}},{path:root+'/consent',body:{allow_chat:true}}]);
  await act(async()=>tree.unmount());
});

test('credential change discards typed secrets and ignores an older status reply', async () => {
  const root='/api/telegram-account/onboarding';
  const json=(v:unknown)=>new Response(JSON.stringify(v),{headers:{'Content-Type':'application/json'}});
  let holdStatus=false;
  let resolveOld: ((r:Response)=>void)|undefined;
  let phase='idle';
  let statusReads=0;
  globalThis.fetch=async(input,init)=>{
    const path=new URL(String(input),'http://localhost:42617').pathname;
    if(path==='/api/agents/available') return json({agents:[{alias:'agent',enabled:true}]});
    if(path===root+'/status'){
      statusReads++;
      if(holdStatus){
        holdStatus=false;
        return new Promise<Response>(resolve=>{resolveOld=resolve;});
      }
      return json({phase,alias:null,setup_id:null,prompt:null,prompt_id:null,qr_matrix:null,candidate:null,verified_identity:null,chat_allowed:false,voice_allowed:false,voice_available:false});
    }
    if(path===root+'/credentials/status') return json({configured:false,api_id:null,authenticated_checkpoint:false});
    assert.equal(path,root+'/preview');
    assert.equal(init?.method,'POST');
    return json({alias:'personal',native_library:'/trusted/libtdjson.dylib',native_digest:'a'.repeat(64),existing:false,resumable:false,saved_credentials:false,existing_api_id:null});
  };
  const flush=async()=>{for(let i=0;i<3;i++)await new Promise<void>(resolve=>setImmediate(resolve));};
  let tree!:ReactTestRenderer;
  await act(async()=>{tree=create(createElement(TelegramAccountOnboarding,{channelAlias:'personal',view:'bind'}));await flush();});
  await act(async()=>{tree.root.findAllByType('input').find(n=>n.props.type==='password')!.props.onChange({target:{value:'secret-fixture'}});});
  holdStatus=true;
  await act(async()=>{intervalCallback?.();await flush();});
  assert.ok(resolveOld);
  const inFlightReads=statusReads;
  await act(async()=>{intervalCallback?.();await flush();});
  assert.equal(statusReads,inFlightReads,'a slow status request must not spawn an overlapping poll');
  phase='unavailable';
  await act(async()=>{fakeWindow.dispatchEvent(new Event('zeroclaw-credentials-changed'));await flush();});
  await act(async()=>{resolveOld!(json({phase:'confirm_owner',setup_id:'stale-setup',candidate:{alias:'private',agent:'agent',self_id:11,owner_id:999999,owner_chat_id:999999},prompt:null,prompt_id:null,qr_matrix:null,verified_identity:'old-secret-user',chat_allowed:false}));await flush();});
  assert.equal(tree.root.findAllByType('input').filter(n=>n.props.type==='password').length,0);
  const rendered=JSON.stringify(tree.toJSON());
  assert.ok(!rendered.includes('secret-fixture'));
  assert.ok(!rendered.includes('999999'));
  assert.ok(!rendered.includes('old-secret-user'));
  assert.equal(tree.root.findAllByType('button').some(n=>n.children.includes('Finish setup')),false);
  await act(async()=>tree.unmount());
});

test('Bind identity scoped to another native account does not expose active login prompt', async () => {
  const root = '/api/telegram-account/onboarding';
  globalThis.fetch = async (input, init) => {
    const path = new URL(String(input), 'http://localhost:42617').pathname;
    assert.notEqual(init?.method, 'POST');
    const body = path === root + '/status'
      ? {phase:'login', alias:'other', setup_id:'other-setup', prompt:'code', prompt_id:'other-prompt',
          qr_matrix:null, candidate:null, verified_identity:null, chat_allowed:false}
      : {agents:[{alias:'agent', enabled:true}]};
    return new Response(JSON.stringify(body), {headers:{'Content-Type':'application/json'}});
  };
  let tree!: ReactTestRenderer;
  await act(async () => {
    tree = create(createElement(BindChannelForm, {channelType:'telegram_account', alias:'personal'}));
    for (let i=0;i<3;i++) await new Promise<void>(resolve=>setImmediate(resolve));
  });
  assert.deepEqual(tree.root.findAllByType('input'), []);
  assert.ok(!JSON.stringify(tree.toJSON()).includes('other-prompt'));
  await act(async()=>tree.unmount());
});

test('Bind identity recovers initial status failure without remount and stops after authorization denial', async () => {
  const root='/api/telegram-account/onboarding';
  const json=(v:unknown)=>new Response(JSON.stringify(v),{headers:{'Content-Type':'application/json'}});
  let response=503;
  let resolveFirst: ((r:Response)=>void)|undefined;
  let statusReads=0;
  globalThis.fetch=async(input)=>{
    const path=new URL(String(input),'http://localhost:42617').pathname;
    if(path===root+'/status'){
      statusReads++;
      if(statusReads===1) return new Promise<Response>(resolve=>{resolveFirst=resolve;});
      if(response!==200) return new Response(null,{status:response});
      return json({phase:'idle',alias:null,setup_id:null,prompt:null,prompt_id:null,qr_matrix:null,candidate:null,verified_identity:null,chat_allowed:false});
    }
    if(path===root+'/preview') return json({alias:'personal',native_library:'/trusted/libtdjson.so',native_digest:'a'.repeat(64)});
    if(path===root+'/credentials/status') return json({configured:true,api_id:123,authenticated_checkpoint:false});
    throw new Error('unexpected fixture route '+path);
  };
  const flush=async()=>{for(let i=0;i<5;i++)await new Promise<void>(resolve=>setImmediate(resolve));};
  let tree!:ReactTestRenderer;
  await act(async()=>{tree=create(createElement(BindChannelForm,{channelType:'telegram_account',alias:'personal'}));await flush();});
  assert.match(JSON.stringify(tree.toJSON()),/Loading/i);
  await act(async()=>{resolveFirst!(new Response(null,{status:503}));await flush();});
  assert.ok(tree.root.findByProps({role:'alert'}));
  assert.ok(tree.root.findAllByType('button').some(n=>n.children.includes('Retry')));
  assert.ok(intervalCallback,'transient initial failure should schedule recovery');
  response=200;
  await act(async()=>{intervalCallback?.();await flush();});
  assert.deepEqual(tree.root.findAllByType('input').map(n=>n.props.type),['radio','radio']);
  assert.equal(tree.root.findAllByProps({role:'alert'}).length,0);
  response=503;
  for(let i=0;i<3;i++) await act(async()=>{intervalCallback?.();await flush();});
  assert.equal(intervalCallback,null,'automatic recovery is bounded across consecutive failures');
  assert.equal(tree.root.findAllByType('input').length,0);
  response=200;
  await act(async()=>{tree.root.findAllByType('button').find(n=>n.children.includes('Retry'))!.props.onClick();await flush();});
  assert.deepEqual(tree.root.findAllByType('input').map(n=>n.props.type),['radio','radio']);
  response=403;
  await act(async()=>{intervalCallback?.();await flush();});
  assert.equal(intervalCallback,null,'authorization denial stops automatic polling');
  assert.equal(tree.root.findAllByType('input').length,0);
  await act(async()=>tree.unmount());
});
