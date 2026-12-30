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

test('paired web wizard confirms one exact owner with no terminal action or persisted credential', async () => {
  const root = '/api/telegram-account/onboarding';
  let phase = 'idle';
  let allowed = false;
  const bodies: Array<{path:string; body:Record<string,unknown>}> = [];
  const json = (value: unknown) => new Response(JSON.stringify(value), {headers:{'Content-Type':'application/json'}});
  globalThis.fetch = async (input,init) => {
    const path = new URL(String(input),'http://localhost:42617').pathname;
    if (path === '/api/agents/available') return json({agents:[{alias:'agent',enabled:true}]});
    if (path === root + '/status') {
      return json({phase,setup_id: ['login','confirm_owner'].includes(phase) ? 'setup1':null,
        qr_matrix:null, prompt: phase === 'login' ? 'code':null, prompt_id:phase === 'login' ? 'prompt1':null,
        candidate: ['confirm_owner','connected'].includes(phase) ? {alias:'personal',agent:'agent',self_id:11,owner_id:42,owner_chat_id:42}:null,
        verified_username: phase === 'confirm_owner' ? '@owner_fixture':null, chat_allowed: allowed});
    }
    if (init?.method === 'POST') {
      const body = JSON.parse(String(init.body)) as Record<string,unknown>;
      bodies.push({path,body});
      switch(path) {
        case root + '/preview':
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
    tree.root.findByType('form').props.onSubmit({preventDefault() {}});
    await flush();
  });
  await submit();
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
  const begin=bodies.find(b=>b.path===root+'/begin')!.body;
  assert.equal(begin.trusted_library_digest,'a'.repeat(64));
  assert.equal(begin.api_hash,'b'.repeat(32));
  assert.equal(begin.existing_database_key,null);
  assert.equal(begin.owner_username,'@owner_fixture');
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
  await act(async () => { input(p=>p.type==='checkbox').props.onChange({target:{checked:false}}); await flush(); });
  assert.deepEqual(bodies.find(b=>b.path===root+'/consent')!.body,{allow_chat:false});
  assert.equal(allowed,false);
  await act(async () => tree.unmount());
});


test('local QR default renders newest matrix and clears before password input', async () => {
  const root = '/api/telegram-account/onboarding';
  let phase = 'idle';
  let matrix = ['1' + '0'.repeat(20), ...Array.from({length:20}, () => '0'.repeat(21))];
  const bodies: Array<Record<string,unknown>> = [];
  const json = (value: unknown) => new Response(JSON.stringify(value), {headers:{'Content-Type':'application/json'}});
  globalThis.fetch = async (input,init) => {
    const path = new URL(String(input),'http://localhost:42617').pathname;
    if (path === '/api/agents/available') return json({agents:[{alias:'agent',enabled:true}]});
    if (path === root + '/status') return json({phase, setup_id:phase === 'idle'?null:'setup2', qr_matrix:phase === 'qr'?matrix:null, prompt:phase==='login'?'password':null, prompt_id:phase==='login'?'prompt2':null, candidate:null, verified_username:null, chat_allowed:false});
    if (path === root + '/preview') return json({alias:'personal',agent:'agent',native_library:'/trusted/libtdjson.dylib',native_digest:'a'.repeat(64),existing:false,resumable:false,saved_credentials:false,existing_api_id:null});
    if (path === root + '/begin' && init?.method === 'POST') { bodies.push(JSON.parse(String(init.body))); phase='qr'; return new Response(null,{status:204}); }
    throw new Error('unexpected fixture route');
  };
  const flush = async () => { for(let i=0;i<3;i++) await new Promise<void>(resolve=>setImmediate(resolve)); };
  let tree!: ReactTestRenderer;
  await act(async()=>{tree=create(createElement(TelegramAccountOnboarding)); await flush();});
  const submit = async () => act(async()=>{tree.root.findByType('form').props.onSubmit({preventDefault(){}}); await flush();});
  await submit();
  const input=(predicate:(props:Record<string,unknown>)=>boolean)=>tree.root.findAllByType('input').find(node=>predicate(node.props))!;
  await act(async()=>{
    input(p=>p.maxLength===65).props.onChange({target:{value:'@owner_fixture'}});
    input(p=>p.type==='number').props.onChange({target:{value:'123'}});
    input(p=>p.type==='password').props.onChange({target:{value:'b'.repeat(32)}});
    input(p=>p.type==='checkbox').props.onChange({target:{checked:true}});
  });
  await submit();
  assert.equal(bodies[0]?.login_method,'qr');
  assert.equal(tree.root.findByType('svg').props.viewBox,'0 0 29 29');
  assert.equal(tree.root.findByType('path').props.d,'M4 4h1v1h-1z');
  matrix = ['01'+'0'.repeat(19), ...Array.from({length:20},()=> '0'.repeat(21))];
  await act(async()=>{intervalCallback?.(); await flush();});
  assert.equal(tree.root.findByType('path').props.d,'M5 4h1v1h-1z');
  phase='login';
  await act(async()=>{intervalCallback?.(); await flush();});
  assert.equal(tree.root.findAllByType('svg').length,0);
  assert.equal(input(p=>p.type==='password').props.value,'');
  await act(async()=>tree.unmount());
});

test('voice setup is explicit and each reviewed incoming offer is decided once', async () => {
  const root = '/api/telegram-account/onboarding';
  let phase = 'confirm_owner';
  let voice = false; let voicePending = false;
  const calls: Array<{path:string;body:Record<string,unknown>}> = [];
  const json = (v:unknown) => new Response(JSON.stringify(v),{headers:{'Content-Type':'application/json'}});
  globalThis.fetch = async (input, init) => {
    const path = new URL(String(input),'http://localhost:42617').pathname;
    if(path === '/api/agents/available') return json({agents:[{alias:'agent',enabled:true}]});
    if(path === root+'/status') return json({phase, setup_id:phase==='confirm_owner'?'voice-setup':null, qr_matrix:null,prompt:null,prompt_id:null,candidate:{alias:'personal',agent:'agent',self_id:11,owner_id:42,owner_chat_id:42},verified_username:'@owner_fixture',chat_allowed:false,voice_allowed:voice,voice_restart_required:voicePending,voice_profiles:phase==='confirm_owner'||(!voice&&!voicePending)?['openai-codex:fixture']:[]});
    if(init?.method!=='POST') throw Error('unexpected request');
    const body=JSON.parse(String(init.body)) as Record<string,unknown>; calls.push({path,body});
    switch(path) {
      case root+'/confirm': phase='needs_consent'; voice=body.voice_profile==='openai-codex:fixture'; break;
      case root+'/voice-review': return json({offer_id:'opaque-fixture'});
      case root+'/voice-decision': break;
      case root+'/voice-revoke': voice=false; voicePending=false; break;
      case root+'/voice-enable': voicePending=body.voice_profile==='openai-codex:fixture'; break;
      default: throw Error('unexpected route');
    }
    return new Response(null,{status:204});
  };
  const flush=async()=>{for(let i=0;i<3;i++)await new Promise<void>(resolve=>setImmediate(resolve));};
  let tree!:ReactTestRenderer;
  await act(async()=>{tree=create(createElement(TelegramAccountOnboarding));await flush();});
  const select=tree.root.findByType('select');
  assert.equal(select.props.value,'');
  const click=async(label:string)=>act(async()=>{tree.root.findAllByType('button').find(node=>node.children.includes(label))!.props.onClick();await flush();});
  await act(async()=>{select.props.onChange({target:{value:'openai-codex:fixture'}});});
  await click('Finish setup');
  assert.deepEqual(calls[0],{path:root+'/confirm',body:{setup_id:'voice-setup',allow_chat:false,voice_profile:'openai-codex:fixture'}});
  assert.equal(voice,true);
  await act(async()=>{intervalCallback?.();await flush();});
  assert.equal(calls.length,1,'status polling cannot mint a call review');
  await click('Review incoming call');
  await click('Accept this call');
  assert.deepEqual(calls[2],{path:root+'/voice-decision',body:{offer_id:'opaque-fixture',accept:true}});
  assert.equal(tree.root.findAllByType('button').some(n=>n.children.includes('Accept this call')),false);
  await click('Review incoming call');
  await click('Decline this call');
  assert.deepEqual(calls[4],{path:root+'/voice-decision',body:{offer_id:'opaque-fixture',accept:false}});
  await click('Disable voice and forget consent');
  assert.equal(voice,false);
  assert.equal(tree.root.findAllByType('button').some(n=>n.children.includes('Review incoming call')),false);
  await act(async()=>{tree.root.findByType('select').props.onChange({target:{value:'openai-codex:fixture'}});});
  await click('Remember voice consent (restart required)');
  assert.equal(voice,false);
  assert.equal(voicePending,true);
  assert.deepEqual(calls[calls.length-1],{path:root+'/voice-enable',body:{voice_profile:'openai-codex:fixture'}});
  assert.equal(tree.root.findAllByType('button').some(n=>n.children.includes('Review incoming call')),false);
  await click('Disable voice and forget consent');
  assert.equal(voicePending,false);
  assert.equal(voice,false);
  assert.deepEqual([...stored.values()],['fixture-paired-device']);
  await act(async()=>tree.unmount());
});
