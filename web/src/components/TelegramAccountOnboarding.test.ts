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

test('paired web wizard confirms one exact owner with no terminal action or persisted credential', async () => {
  const root = '/api/telegram-account/onboarding';
  let phase = 'idle';
  let allowed = false;
  let libraryInstalled = false;
  let bound = false;
  const bodies: Array<{path:string; body:Record<string,unknown>}> = [];
  const json = (value: unknown) => new Response(JSON.stringify(value), {headers:{'Content-Type':'application/json'}});
  globalThis.fetch = async (input,init) => {
    const path = new URL(String(input),'http://localhost:42617').pathname;
    if (path.startsWith(root)) assert.equal(init?.cache,'no-store');
    if (path === '/api/agents/available') return json({agents:[{alias:'agent',enabled:true}]});
    if (path === root + '/status') {
      return json({phase,setup_id: ['login','confirm_owner'].includes(phase) ? 'setup1':null,
        qr_matrix:null, prompt: phase === 'login' ? 'code':null, prompt_id:phase === 'login' ? 'prompt1':null,
        candidate: ['confirm_owner','connected'].includes(phase) ? {alias:'personal',agent:'agent',self_id:11,owner_id:42,owner_chat_id:42}:null,
        verified_identity: phase === 'confirm_owner' ? '@owner_fixture':null, chat_allowed: allowed,
        voice_allowed:false,voice_available:false});
    }
    if (init?.method === 'POST') {
      const body = JSON.parse(String(init.body)) as Record<string,unknown>;
      bodies.push({path,body});
      switch(path) {
        case root + '/preview':
          assert.deepEqual(body, {alias:'personal'});
          if (!bound) return Response.json({code:'telegram_account_owner_required', message:'Telegram account agent binding required'}, {status:409});
          if (!libraryInstalled) return Response.json({code:'telegram_native_library_missing', message:'TDLib library missing'}, {status:409});
          return json({alias:'personal',agent:'agent',native_library:'/trusted/libtdjson.dylib',native_digest:'a'.repeat(64),
            existing:false,resumable:false,saved_credentials:false,existing_api_id:null});
        case root + '/begin': phase='login'; break;
        case root + '/answer': phase='confirm_owner'; break;
        case root + '/confirm': phase='connected'; allowed=body.allow_chat === true; break;
        case root + '/consent': allowed=body.allow_chat === true; break;
        default: throw new Error('unexpected local fixture route');
      }
      return new Response(null,{status:204});
    }
    return json({});
  };
  const flush = async () => { for (let i=0;i<3;i++) await new Promise<void>(resolve => setImmediate(resolve)); };
  let tree!: ReactTestRenderer;
  await act(async () => { tree=create(createElement(TelegramAccountOnboarding)); await flush(); });
  const submit = async () => act(async () => {
    const form = tree.root.findByType('form');
    form.props.onSubmit({preventDefault() {}});
    // Two synchronous submissions must not race a one-use native action.
    form.props.onSubmit({preventDefault() {}});
    await flush();
  });
  assert.equal(tree.root.findAllByType('select').length, 0);
  await submit();
  assert.match(String(tree.root.findByProps({role:'alert'}).children[0]), /Agents.*Channels/);
  bound = true;
  await submit();
  assert.equal(tree.root.findByProps({role:'alert'}).children[0], 'Install or restore the configured TDLib library, then try again.');
  libraryInstalled = true;
  await submit();
  assert.equal(tree.root.findAllByProps({role:'alert'}).length, 0);
  const input = (predicate: (props: Record<string,unknown>)=>boolean) => tree.root.findAllByType('input').find(node=>predicate(node.props))!;
  await act(async () => {
    input(p=>p.maxLength===65).props.onChange({target:{value:'@owner_fixture'}});
    input(p=>p.type==='number').props.onChange({target:{value:'123'}});
    input(p=>p.type==='password').props.onChange({target:{value:'b'.repeat(32)}});
    input(p=>p.type==='checkbox').props.onChange({target:{checked:true}});
    tree.root.findAllByType('input').filter(node=>node.props.type==='radio')[1]!.props.onChange();
  });
  await submit();
  assert.equal(phase,'login');
  assert.equal(bodies.filter(b=>b.path===root+'/begin').length,1);
  const begin=bodies.find(b=>b.path===root+'/begin')!.body;
  assert.equal(begin.agent,'agent');
  assert.equal(begin.trusted_library_digest,'a'.repeat(64));
  assert.equal(begin.api_hash,'b'.repeat(32));
  assert.equal(begin.owner_identity,'@owner_fixture');
  assert.equal(begin.login_method,'phone');
  await act(async () => { input(p=>p.type==='password').props.onChange({target:{value:'12345'}}); });
  await submit();
  assert.equal(phase,'confirm_owner');
  assert.equal(input(p=>p.type==='checkbox').props.checked,false);
  await act(async () => { input(p=>p.type==='checkbox').props.onChange({target:{checked:true}}); });
  await act(async () => {
    tree.root.findAllByType('button').find(node=>node.children.includes('Finish setup'))!.props.onClick();
    await flush();
  });
  assert.equal(phase,'connected');
  assert.deepEqual(bodies.find(b=>b.path===root+'/answer')!.body,{setup_id:'setup1',prompt_id:'prompt1',value:'12345'});
  assert.deepEqual(bodies.find(b=>b.path===root+'/confirm')!.body,{setup_id:'setup1',allow_chat:true});
  assert.deepEqual([...stored.values()],['fixture-paired-device']);
  await act(async () => { tree.root.findAllByType('button').find(node=>node.props['aria-label']==='Disable chat')!.props.onClick(); await flush(); });
  assert.deepEqual(bodies.find(b=>b.path===root+'/consent')!.body,{allow_chat:false});
  assert.equal(allowed,false);
  await act(async () => tree.unmount());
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
    if (path === root+'/preview') return json({alias:'personal',agent:'agent',native_library:'/trusted/libtdjson.so',native_digest:'a'.repeat(64),existing:false,resumable:false,saved_credentials:false,existing_api_id:null});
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
  assert.deepEqual(bodies.find(b=>b.path===root+'/authenticate')!.body,{alias:'personal',agent:'agent',trusted_library_digest:'a'.repeat(64),login_method:'qr'});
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
  await act(async()=>{tree=create(createElement(TelegramAccountOnboarding));await flush();});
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
      return json({phase,setup_id:null,prompt:null,prompt_id:null,qr_matrix:null,candidate:null,verified_identity:null,chat_allowed:false,voice_allowed:false,voice_available:false});
    }
    assert.equal(path,root+'/preview');
    assert.equal(init?.method,'POST');
    return json({alias:'personal',agent:'agent',native_library:'/trusted/libtdjson.dylib',native_digest:'a'.repeat(64),existing:false,resumable:false,saved_credentials:false,existing_api_id:null});
  };
  const flush=async()=>{for(let i=0;i<3;i++)await new Promise<void>(resolve=>setImmediate(resolve));};
  let tree!:ReactTestRenderer;
  await act(async()=>{tree=create(createElement(TelegramAccountOnboarding));await flush();});
  await act(async()=>{tree.root.findByType('form').props.onSubmit({preventDefault(){}});await flush();});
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
