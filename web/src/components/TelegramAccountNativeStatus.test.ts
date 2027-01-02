import assert from 'node:assert/strict';
import test from 'node:test';
import React, { createElement } from 'react';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';

const storage = {
  getItem: (key: string) => key === 'zeroclaw_token' ? 'fixture-paired-device' : null,
  setItem() {}, removeItem() {},
};
const location = { protocol:'http:', host:'localhost:42617', hostname:'localhost', port:'42617', pathname:'/config/channels/telegram_account/private', search:'' };
let polls = 0;
const fakeWindow = Object.assign(new EventTarget(), {
  location, setTimeout, clearTimeout,
  setInterval: () => { polls++; return 1; },
  clearInterval: () => {},
});
Object.assign(globalThis, {
  React, window:fakeWindow, document:Object.assign(new EventTarget(), {visibilityState:'visible'}),
  location, localStorage:storage, sessionStorage:storage, IS_REACT_ACT_ENVIRONMENT:true,
});
const { AUTH_EVENTS } = await import('../lib/auth.ts');
const { TelegramAccountNativeStatus } = await import('./TelegramAccountNativeStatus.tsx');
const native = (channelAlias:string) => createElement(TelegramAccountNativeStatus,{channelAlias});
const root = '/api/telegram-account/onboarding';
const json = (value: unknown) => new Response(JSON.stringify(value), {headers:{'Content-Type':'application/json'}});
const digest = 'a'.repeat(64);
const otherDigest = 'b'.repeat(64);
const flush = async () => { for(let i=0;i<4;i++) await new Promise<void>(resolve=>setImmediate(resolve)); };
const text = (tree:ReactTestRenderer) => JSON.stringify(tree.toJSON());

function fixture() {
  const requests:Array<{path:string;alias:string;signal:AbortSignal | null | undefined; resolve:(r:Response)=>void}> = [];
  polls=0;
  globalThis.fetch = async(input,init)=>{
    const path=new URL(String(input),'http://localhost:42617').pathname;
    assert.equal(init?.cache,'no-store');
    const alias=JSON.parse(String(init?.body??'{}')).alias;
    return new Promise<Response>(resolve=>requests.push({path,alias,signal:init?.signal,resolve}));
  };
  const resolve = async (index:number,value:unknown) => act(async()=>{
    const request=requests[index];
    assert.ok(request);
    request.resolve(json(value));await flush();
  });
  return {requests,resolve};
}

test('Native diagnostic opens immediately and requests the artifact without login status or polling', async()=>{
  const {requests,resolve}=fixture();
  let tree!:ReactTestRenderer;
  try {
    await act(async()=>{tree=create(native('private'));await flush();});
    assert.match(text(tree),/Checking/);
    assert.doesNotMatch(text(tree),/Native status|Not connected/);
    assert.deepEqual(requests.map(({path,alias})=>({path,alias})),[{path:root+'/native/status',alias:'private'}]);
    await resolve(0,{path:'/trusted/libtdjson.so',sha256:digest,trusted:true,missing:false});
    assert.match(text(tree),/Native library/);
    assert.match(text(tree),/\/trusted\/libtdjson.so/);
    assert.match(text(tree),/SHA-256/);
    assert.match(text(tree),new RegExp(digest));
    assert.match(text(tree),/Verified/);
    assert.equal(tree.root.findAllByType('input').length,0);
    assert.equal(polls,0);
  } finally { if(tree) await act(async()=>tree.unmount()); }
});

test('Native diagnostic distinguishes a missing library from present but untrusted', async()=>{
  const {requests,resolve}=fixture();
  let tree!:ReactTestRenderer;
  try {
    await act(async()=>{tree=create(native('private'));await flush();});
    assert.equal(requests[0]!.path,root+'/native/status');
    await resolve(0,{path:'/missing/libtdjson.so',sha256:null,trusted:false,missing:true});
    assert.match(text(tree),/Missing/);
    assert.match(text(tree),/Install or restore/);
    assert.doesNotMatch(text(tree),/Verified/);
    await act(async()=>{tree.update(native('other'));await flush();});
    assert.match(text(tree),/Checking/);
    assert.doesNotMatch(text(tree),/\/missing\/libtdjson.so/);
    await resolve(1,{path:'/untrusted/libtdjson.so',sha256:otherDigest,trusted:false,missing:false});
    assert.match(text(tree),/Administrator installation required/);
    assert.match(text(tree),new RegExp(otherDigest));
    assert.doesNotMatch(text(tree),/Missing|Verified/);
  } finally { if(tree) await act(async()=>tree.unmount()); }
});

test('Native diagnostic ignores stale alias and auth results and cancels on unmount', async()=>{
  const {requests,resolve}=fixture();
  let tree!:ReactTestRenderer;
  try {
    await act(async()=>{tree=create(native('first'));await flush();});
    await act(async()=>{tree.update(native('second'));await flush();});
    assert.equal(requests[0]!.signal?.aborted,true);
    assert.deepEqual(requests.map(({alias})=>alias),['first','second']);
    await resolve(0,{path:'/stale/libtdjson.so',sha256:digest,trusted:true,missing:false});
    assert.doesNotMatch(text(tree),/\/stale\/libtdjson.so|Verified/);
    await act(async()=>{fakeWindow.dispatchEvent(new Event(AUTH_EVENTS.accessLost));await flush();});
    assert.equal(requests[1]!.signal?.aborted,true);
    await resolve(1,{path:'/denied/libtdjson.so',sha256:digest,trusted:true,missing:false});
    assert.doesNotMatch(text(tree),/\/denied\/libtdjson.so|Verified/);
    await act(async()=>{fakeWindow.dispatchEvent(new Event(AUTH_EVENTS.resumed));await flush();});
    assert.equal(requests[2]!.alias,'second');
    assert.match(text(tree),/Checking/);
    await resolve(2,{path:'/fresh/libtdjson.so',sha256:otherDigest,trusted:true,missing:false});
    assert.match(text(tree),/\/fresh\/libtdjson.so/);
    await act(async()=>{fakeWindow.dispatchEvent(new Event(AUTH_EVENTS.credentialsChanged));await flush();});
    assert.doesNotMatch(text(tree),/\/fresh\/libtdjson.so/);
    await act(async()=>tree.unmount());
    assert.equal(requests[3]!.signal?.aborted,true);
    await resolve(3,{path:'/late/libtdjson.so',sha256:digest,trusted:true,missing:false});
  } finally { if(tree) await act(async()=>tree.unmount()); }
});

test('Native diagnostic reports a failed request and supports a fresh retry', async()=>{
  const {requests,resolve}=fixture();
  let tree!:ReactTestRenderer;
  try {
    await act(async()=>{tree=create(native('private'));await flush();});
    await act(async()=>{requests[0]!.resolve(new Response(null,{status:409}));await flush();});
    assert.match(text(tree),/Unavailable/);
    const retry=tree.root.findAllByType('button').find(n=>n.children.includes('Retry'));
    assert.ok(retry);
    await act(async()=>{retry.props.onClick();await flush();});
    assert.match(text(tree),/Checking/);
    assert.equal(requests.length,2);
    await resolve(1,{path:'/trusted/libtdjson.so',sha256:digest,trusted:true,missing:false});
    assert.match(text(tree),/Verified/);
  } finally { if(tree) await act(async()=>tree.unmount()); }
});
