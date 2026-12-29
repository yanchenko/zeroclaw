import assert from 'node:assert/strict';
import test from 'node:test';
import React, { createElement } from 'react';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';

const stored = new Map([['zeroclaw_token', 'fixture-paired-device']]);
const storage = { getItem: (key: string) => stored.get(key) ?? null, setItem: (key: string, value: string) => stored.set(key,value), removeItem: (key: string) => stored.delete(key) };
const location = { protocol:'http:', host:'localhost:42617', hostname:'localhost', port:'42617', pathname:'/integrations', search:'' };
const fakeWindow = Object.assign(new EventTarget(), { location, setTimeout, clearTimeout, setInterval: () => 1, clearInterval: () => {} });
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
        prompt: phase === 'login' ? 'code':null, prompt_id:phase === 'login' ? 'prompt1':null,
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
  });
  await submit();
  assert.equal(phase,'login');
  const begin=bodies.find(b=>b.path===root+'/begin')!.body;
  assert.equal(begin.trusted_library_digest,'a'.repeat(64));
  assert.equal(begin.api_hash,'b'.repeat(32));
  assert.equal(begin.existing_database_key,null);
  assert.equal(begin.owner_username,'@owner_fixture');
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
