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
    if (path.startsWith(root)) assert.equal(init?.cache,'no-store');
    if (path === '/api/agents/available') return json({agents:[{alias:'agent',enabled:true}]});
    if (path === root + '/status') {
      return json({phase,setup_id: ['login','confirm_owner'].includes(phase) ? 'setup1':null,
        qr_matrix:null, prompt: phase === 'login' ? 'code':null, prompt_id:phase === 'login' ? 'prompt1':null,
        candidate: ['confirm_owner','connected'].includes(phase) ? {alias:'personal',agent:'agent',self_id:11,owner_id:42,owner_chat_id:42}:null,
        verified_username: phase === 'confirm_owner' ? '@owner_fixture':null, chat_allowed: allowed,
        voice_allowed:false,voice_available:false});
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
    const form = tree.root.findByType('form');
    form.props.onSubmit({preventDefault() {}});
    // Two synchronous submissions must not race a one-use native action.
    form.props.onSubmit({preventDefault() {}});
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
  assert.equal(bodies.filter(b=>b.path===root+'/begin').length,1);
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
    if (path.startsWith(root)) assert.equal(init?.cache,'no-store');
    if (path === '/api/agents/available') return json({agents:[{alias:'agent',enabled:true}]});
    if (path === root + '/status') return json({phase, setup_id:phase === 'idle'?null:'setup2', qr_matrix:phase === 'qr'?matrix:null, prompt:phase==='login'?'password':null, prompt_id:phase==='login'?'prompt2':null, candidate:null, verified_username:null, chat_allowed:false});
    if (path === root + '/preview') return json({alias:'personal',agent:'agent',native_library:'/trusted/libtdjson.dylib',native_digest:'a'.repeat(64),existing:false,resumable:false,saved_credentials:false,existing_api_id:null});
    if (path === root + '/begin' && init?.method === 'POST') { bodies.push(JSON.parse(String(init.body))); phase='qr'; return new Response(null,{status:204}); }
    if (path === root + '/cancel' && init?.method === 'POST') { bodies.push(JSON.parse(String(init.body))); phase='restart_required'; return new Response(null,{status:204}); }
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
  await act(async()=>{input(p=>p.type==='password').props.onChange({target:{value:'synthetic-secret'}});});
  await act(async()=>{tree.root.findAllByType('button').find(n=>n.children.includes('Cancel'))!.props.onClick();await flush();});
  assert.deepEqual(bodies[1],{setup_id:'setup2'});
  assert.equal(tree.root.findAllByType('input').filter(n=>n.props.type==='password').length,0);
  assert.equal(tree.root.findAllByType('svg').length,0);
  await act(async()=>tree.unmount());
});


test('Chat-only confirmation ignores obsolete Voice offer fields and never sends a Voice request', async () => {
  const root = '/api/telegram-account/onboarding';
  let phase = 'confirm_owner';
  const calls: Array<{path:string;body:Record<string,unknown>}> = [];
  const json = (v:unknown) => new Response(JSON.stringify(v),{headers:{'Content-Type':'application/json'}});
  globalThis.fetch = async (input, init) => {
    const path = new URL(String(input),'http://localhost:42617').pathname;
    if (path === '/api/agents/available') return json({agents:[{alias:'agent',enabled:true}]});
    if (path === root+'/status') return json({
      phase,setup_id:phase==='confirm_owner'?'setup-fixture':null,
      prompt:null,prompt_id:null,qr_matrix:null,candidate:{alias:'personal',agent:'agent',self_id:11,owner_id:42,owner_chat_id:42},
      verified_username:'@owner_fixture',chat_allowed:false,voice_allowed:false,voice_available:false,
      voice_profiles:['openai-codex:obsolete-fixture'],voice_restart_required:true
    });
    assert.equal(path,root+'/confirm');
    assert.equal(init?.method,'POST');
    calls.push({path,body:JSON.parse(String(init.body))});
    phase='needs_consent';
    return new Response(null,{status:204});
  };
  const flush=async()=>{for(let i=0;i<3;i++)await new Promise<void>(resolve=>setImmediate(resolve));};
  let tree!:ReactTestRenderer;
  await act(async()=>{tree=create(createElement(TelegramAccountOnboarding));await flush();});
  assert.equal(tree.root.findAllByType('select').length,0);
  assert.equal(tree.root.findByType('input').props.checked,false);
  await act(async()=>{tree.root.findAllByType('button').find(n=>n.children.includes('Finish setup'))!.props.onClick();await flush();});
  assert.deepEqual(calls,[{path:root+'/confirm',body:{setup_id:'setup-fixture',allow_chat:false}}]);
  assert.equal(tree.root.findAllByType('button').some(n=>n.children.includes('Review incoming call')),false);
  assert.equal(tree.root.findAllByType('select').length,0);
  await act(async()=>{intervalCallback?.();await flush();});
  assert.equal(calls.length,1);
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
      return json({phase,setup_id:null,prompt:null,prompt_id:null,qr_matrix:null,candidate:null,verified_username:null,chat_allowed:false,voice_allowed:false,voice_available:false});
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
  await act(async()=>{resolveOld!(json({phase:'confirm_owner',setup_id:'stale-setup',candidate:{alias:'private',agent:'agent',self_id:11,owner_id:999999,owner_chat_id:999999},prompt:null,prompt_id:null,qr_matrix:null,verified_username:'old-secret-user',chat_allowed:false}));await flush();});
  assert.equal(tree.root.findAllByType('input').filter(n=>n.props.type==='password').length,0);
  const rendered=JSON.stringify(tree.toJSON());
  assert.ok(!rendered.includes('secret-fixture'));
  assert.ok(!rendered.includes('999999'));
  assert.ok(!rendered.includes('old-secret-user'));
  assert.equal(tree.root.findAllByType('button').some(n=>n.children.includes('Finish setup')),false);
  await act(async()=>tree.unmount());
});

test('paired Voice consent distinguishes a saved grant from an active provider and revokes independently of Chat', async () => {
  const root='/api/telegram-account/onboarding';
  const json=(value:unknown)=>new Response(JSON.stringify(value),{headers:{'Content-Type':'application/json'}});
  const calls: Array<{path:string;body:Record<string,unknown>}>=[];
  let voiceAllowed=false;
  let pending=false;
  let provider='gpt_live.personal';
  globalThis.fetch=async(input,init)=>{
    const path=new URL(String(input),'http://localhost:42617').pathname;
    if(path==='/api/agents/available') return json({agents:[{alias:'agent',enabled:true}]});
    if(path===root+'/status') return json({
      phase:'needs_consent',setup_id:null,prompt:null,prompt_id:null,qr_matrix:null,
      candidate:{alias:'personal',agent:'agent',self_id:11,owner_id:42,owner_chat_id:42,voice_provider:provider},
      verified_username:null,chat_allowed:false,voice_allowed:voiceAllowed,voice_available:voiceAllowed,voice_restart_required:pending,
    });
    assert.equal(path,root+'/voice-consent');
    assert.equal(init?.method,'POST');
    assert.equal(init?.cache,'no-store');
    const body=JSON.parse(String(init?.body)) as Record<string,unknown>;
    calls.push({path,body});
    if(body.allow_voice===true) pending=true;
    else {pending=false;voiceAllowed=false;}
    return new Response(null,{status:204});
  };
  const flush=async()=>{for(let i=0;i<3;i++) await new Promise<void>(resolve=>setImmediate(resolve));};
  let tree!:ReactTestRenderer;
  await act(async()=>{tree=create(createElement(TelegramAccountOnboarding));await flush();});
  const button=(label:string)=>tree.root.findAllByType('button').find(n=>n.children.includes(label));
  const click=async(label:string)=>act(async()=>{button(label)!.props.onClick();await flush();});
  const rendered=()=>JSON.stringify(tree.toJSON());
  assert.ok(button('Allow voice calls'));
  assert.equal(calls.length,0,'no automatic consent');
  assert.equal(tree.root.findByType('input').props.checked,false,'Chat remains independent');
  await click('Allow voice calls');
  assert.deepEqual(calls,[{path:root+'/voice-consent',body:{allow_voice:true}}]);
  assert.ok(rendered().includes('Voice consent saved. A restart is required before calls are available.'));
  assert.equal(button('Allow voice calls'),undefined);
  assert.ok(button('Disable voice calls'));
  await click('Disable voice calls');
  assert.deepEqual(calls[calls.length-1]?.body,{allow_voice:false});
  assert.equal(tree.root.findByType('input').props.checked,false);
  await click('Allow voice calls');
  // The backend, not the button click, reports a currently installed provider.
  pending=false;voiceAllowed=true;
  await act(async()=>{intervalCallback?.();await flush();});
  assert.ok(rendered().includes('Voice calls are enabled for this verified peer.'));
  // Explicit revocation remains available even if the reported provider is no longer selectable.
  provider='grok_live.other';
  await act(async()=>{intervalCallback?.();await flush();});
  await click('Disable voice calls');
  assert.deepEqual(calls.map(c=>c.body),[{allow_voice:true},{allow_voice:false},{allow_voice:true},{allow_voice:false}]);
  assert.equal(button('Allow voice calls'),undefined);
  assert.equal(tree.root.findByType('input').props.checked,false);
  await act(async()=>tree.unmount());
});

test('Voice enable refuses an obsolete rendered scope after status or paired authority changes', async () => {
  const root='/api/telegram-account/onboarding';
  const json=(value:unknown)=>new Response(JSON.stringify(value),{headers:{'Content-Type':'application/json'}});
  let owner=42;
  let provider='gpt_live.personal';
  let posts=0;
  globalThis.fetch=async(input,init)=>{
    const path=new URL(String(input),'http://localhost:42617').pathname;
    if(path==='/api/agents/available') return json({agents:[{alias:'agent',enabled:true}]});
    if(path===root+'/status') return json({
      phase:'connected',setup_id:null,prompt:null,prompt_id:null,qr_matrix:null,
      candidate:{alias:'personal',agent:'agent',self_id:11,owner_id:owner,owner_chat_id:owner,voice_provider:provider},
      verified_username:null,chat_allowed:true,voice_allowed:false,voice_available:false,voice_restart_required:false,
    });
    if(init?.method==='POST') {posts++;return new Response(null,{status:204});}
    throw new Error('unexpected local route');
  };
  const flush=async()=>{for(let i=0;i<3;i++) await new Promise<void>(resolve=>setImmediate(resolve));};
  let tree!:ReactTestRenderer;
  await act(async()=>{tree=create(createElement(TelegramAccountOnboarding));await flush();});
  const enable=()=>tree.root.findAllByType('button').find(n=>n.children.includes('Allow voice calls'));
  const old=enable()!.props.onClick;
  owner=43;provider='gemini_live.personal';
  await act(async()=>{intervalCallback?.();await flush();});
  assert.equal(enable(),undefined,'unsupported provider must not offer Voice');
  await act(async()=>{old();await flush();});
  assert.equal(posts,0);
  provider='gpt_live.personal';
  await act(async()=>{intervalCallback?.();await flush();});
  const stale=enable()!.props.onClick;
  await act(async()=>{fakeWindow.dispatchEvent(new Event('zeroclaw-credentials-changed'));await flush();});
  await act(async()=>{stale();await flush();});
  assert.equal(posts,0,'an obsolete paired authority cannot use a prior status button');
  await act(async()=>tree.unmount());
});

test('incoming call review is explicit and a fresh reviewed nonce is decided at most once', async () => {
  const root='/api/telegram-account/onboarding';
  const json=(value:unknown)=>new Response(JSON.stringify(value),{headers:{'Content-Type':'application/json'}});
  const decisions: Array<Record<string,unknown>>=[];
  const offers: Array<string|null>=[null,'offer-first','offer-replacement','offer-accept','offer-expired'];
  let reviews=0;
  globalThis.fetch=async(input,init)=>{
    const path=new URL(String(input),'http://localhost:42617').pathname;
    if(path==='/api/agents/available') return json({agents:[{alias:'agent',enabled:true}]});
    if(path===root+'/status') return json({
      phase:'needs_consent',setup_id:null,prompt:null,prompt_id:null,qr_matrix:null,
      candidate:{alias:'personal',agent:'agent',self_id:11,owner_id:42,owner_chat_id:42,account_generation:1,voice_provider:'gpt_live.personal'},
      verified_username:null,chat_allowed:false,voice_allowed:true,voice_available:true,voice_restart_required:false,
    });
    assert.equal(init?.method,'POST');
    assert.equal(init?.cache,'no-store');
    if(path===root+'/incoming-review'){
      assert.equal(init?.body,undefined);
      return json({offer_id:offers[reviews++]});
    }
    assert.equal(path,root+'/incoming-decision');
    const body=JSON.parse(String(init?.body)) as Record<string,unknown>;
    decisions.push(body);
    return new Response(null,{status:body.offer_id==='offer-expired'?409:204});
  };
  const flush=async()=>{for(let i=0;i<3;i++) await new Promise<void>(resolve=>setImmediate(resolve));};
  let tree!:ReactTestRenderer;
  await act(async()=>{tree=create(createElement(TelegramAccountOnboarding));await flush();});
  const button=(label:string)=>tree.root.findAllByType('button').find(n=>n.children.includes(label));
  const click=async(label:string)=>act(async()=>{const fn=button(label)!.props.onClick;fn();fn();await flush();});
  const rendered=()=>JSON.stringify(tree.toJSON());
  await act(async()=>{intervalCallback?.();await flush();});
  assert.equal(reviews,0,'ordinary status polls must not claim an offer');
  assert.equal(decisions.length,0);
  await click('Review incoming call');
  assert.equal(reviews,1);
  assert.ok(rendered().includes('No incoming call to review.'));
  assert.equal(button('Accept call'),undefined);
  await click('Review incoming call');
  const obsolete=button('Accept call')!.props.onClick;
  assert.ok(button('Decline locally'));
  assert.ok(!rendered().includes('offer-first'),'opaque nonce is not displayed');
  await click('Review incoming call');
  await act(async()=>{obsolete();await flush();});
  assert.equal(decisions.length,0,'an old review cannot decide the replacement offer');
  await click('Decline locally');
  assert.deepEqual(decisions,[{offer_id:'offer-replacement',accept:false}]);
  assert.ok(rendered().includes('Offer declined locally. Remote ringing may continue.'));
  assert.equal(button('Accept call'),undefined);
  await click('Review incoming call');
  await click('Accept call');
  assert.deepEqual(decisions[decisions.length-1],{offer_id:'offer-accept',accept:true});
  assert.ok(rendered().includes('Acceptance requested. Call connection is not confirmed.'));
  await click('Review incoming call');
  await click('Accept call');
  assert.deepEqual(decisions[decisions.length-1],{offer_id:'offer-expired',accept:true});
  assert.equal(decisions.length,3);
  assert.equal(button('Accept call'),undefined,'failed or uncertain decision retires the nonce locally');
  assert.ok(tree.root.findAll(n=>n.props.role==='alert').length>0);
  assert.equal(reviews,5);
  await act(async()=>tree.unmount());
});

test('incoming presentation is retired on paired reauthorization or current Voice scope loss', async () => {
  const root='/api/telegram-account/onboarding';
  const json=(value:unknown)=>new Response(JSON.stringify(value),{headers:{'Content-Type':'application/json'}});
  let owner=42;
  let voiceAllowed=true;
  let reviews=0;
  let decisions=0;
  let resolveReview: ((r:Response)=>void)|undefined;
  globalThis.fetch=async(input,init)=>{
    const path=new URL(String(input),'http://localhost:42617').pathname;
    if(path==='/api/agents/available') return json({agents:[{alias:'agent',enabled:true}]});
    if(path===root+'/status') return json({
      phase:'connected',setup_id:null,prompt:null,prompt_id:null,qr_matrix:null,
      candidate:{alias:'personal',agent:'agent',self_id:11,owner_id:owner,owner_chat_id:owner,account_generation:1,voice_provider:'gpt_live.personal'},
      verified_username:null,chat_allowed:true,voice_allowed:voiceAllowed,voice_available:voiceAllowed,voice_restart_required:false,
    });
    assert.equal(init?.method,'POST');
    if(path===root+'/incoming-review'){
      reviews++;
      if(reviews===1) return new Promise<Response>(resolve=>{resolveReview=resolve;});
      return json({offer_id:'offer-current'});
    }
    assert.equal(path,root+'/incoming-decision');
    decisions++;
    return new Response(null,{status:204});
  };
  const flush=async()=>{for(let i=0;i<3;i++) await new Promise<void>(resolve=>setImmediate(resolve));};
  let tree!:ReactTestRenderer;
  await act(async()=>{tree=create(createElement(TelegramAccountOnboarding));await flush();});
  const button=(label:string)=>tree.root.findAllByType('button').find(n=>n.children.includes(label));
  await act(async()=>{button('Review incoming call')!.props.onClick();await flush();});
  assert.ok(resolveReview);
  await act(async()=>{fakeWindow.dispatchEvent(new Event('zeroclaw-credentials-changed'));await flush();});
  await act(async()=>{resolveReview!(json({offer_id:'offer-old-authority'}));await flush();});
  assert.equal(button('Accept call'),undefined);
  await act(async()=>{button('Review incoming call')!.props.onClick();await flush();});
  const oldDecision=button('Accept call')!.props.onClick;
  owner=43;
  await act(async()=>{intervalCallback?.();await flush();});
  assert.equal(button('Accept call'),undefined);
  await act(async()=>{oldDecision();await flush();});
  assert.equal(decisions,0);
  await act(async()=>{button('Review incoming call')!.props.onClick();await flush();});
  voiceAllowed=false;
  await act(async()=>{intervalCallback?.();await flush();});
  assert.equal(button('Review incoming call'),undefined);
  assert.equal(button('Accept call'),undefined);
  assert.equal(decisions,0);
  await act(async()=>tree.unmount());
});

test('transcript is explicitly enabled, read, expired and cleared without background disclosure', async () => {
  const root='/api/telegram-account/onboarding';
  const json=(value:unknown)=>new Response(JSON.stringify(value),{headers:{'Content-Type':'application/json'}});
  let enabled=false;
  let retainedCallId:string|null=null;
  let reads=0;
  const consents:boolean[]=[];
  let expireView:(()=>void)|undefined;
  const originalTimeout=fakeWindow.setTimeout;
  const originalNow=Date.now;
  fakeWindow.setTimeout=((callback:()=>void,delay?:number,...args:unknown[])=>{
    if (typeof delay==='number' && delay<=1000 && typeof callback==='function') expireView=callback;
    return originalTimeout(callback,delay,...args);
  }) as typeof originalTimeout;
  globalThis.fetch=async(input,init)=>{
    const path=new URL(String(input),'http://localhost:42617').pathname;
    if(path==='/api/agents/available') return json({agents:[{alias:'agent',enabled:true}]});
    if(path===root+'/status') return json({
      phase:'connected',setup_id:null,prompt:null,prompt_id:null,qr_matrix:null,
      candidate:{alias:'personal',agent:'agent',self_id:11,owner_id:42,owner_chat_id:42,account_generation:1,voice_provider:'gpt_live.personal'},
      verified_username:null,chat_allowed:true,voice_allowed:true,voice_available:true,voice_restart_required:false,
      transcript:{enabled,last_call_id:retainedCallId},
    });
    assert.equal(init?.cache,'no-store');
    if(path===root+'/transcript-consent'){
      assert.equal(init?.method,'POST');
      enabled=JSON.parse(String(init.body)).allow_transcript;
      consents.push(enabled);
      if(!enabled) retainedCallId=null;
      return new Response(null,{status:204});
    }
    assert.equal(path,root+'/transcript');
    assert.equal(init?.method??'GET','GET');
    assert.ok(init?.signal);
    reads++;
    // Wall-clock correction during a real GET must not extend the server TTL.
    Date.now=()=>originalNow()-60_000;
    return json({enabled,summary_route:null,last:retainedCallId?{
      call_id:retainedCallId,turns:[
        {role:'caller',sequence:1,text:'fixture-private caller',finalized:true},
        {role:'assistant',sequence:2,text:'<script>fixture-private reply</script>',finalized:false},
      ],gap:true,interrupted:true,missing_caller:false,missing_assistant:false,coverage_unknown:true,summary_attempt:null,
    }:null,expires_in_secs:retainedCallId?1:0});
  };
  const flush=async()=>{for(let i=0;i<3;i++) await new Promise<void>(resolve=>setImmediate(resolve));};
  let tree!:ReactTestRenderer;
  try {
    await act(async()=>{tree=create(createElement(TelegramAccountOnboarding));await flush();});
    const button=(label:string)=>tree.root.findAllByType('button').find(n=>n.children.includes(label) || n.props['aria-label']===label);
    const click=async(label:string)=>act(async()=>{button(label)!.props.onClick();await flush();});
    const rendered=()=>JSON.stringify(tree.toJSON());
    await act(async()=>{intervalCallback?.();await flush();});
    assert.equal(reads,0,'ordinary status refresh must never read raw transcript');
    assert.deepEqual(consents,[]);
    assert.ok(button('Enable transcript for next call')?.children.includes('Enable'));
    assert.ok(!button('Disable and clear transcript'));
    assert.ok(!button('View last call transcript'));
    assert.ok(!rendered().includes('fixture-private'));
    await click('Enable transcript for next call');
    assert.deepEqual(consents,[true]);
    assert.equal(reads,0,'enable must not automatically read the last call');
    assert.ok(button('Disable and clear transcript')?.children.includes('Disable'));
    assert.ok(!button('Enable transcript for next call'));
    assert.ok(!button('View last call transcript'));
    retainedCallId='opaque-call';
    await act(async()=>{intervalCallback?.();await flush();});
    assert.equal(reads,0,'call retention metadata must not read transcript text');
    await click('View last call transcript');
    assert.equal(reads,1);
    assert.ok(rendered().includes('fixture-private caller'));
    assert.ok(rendered().includes('Assistant (generated, not necessarily heard)'));
    assert.ok(rendered().includes('Partial'));
    assert.ok(rendered().includes('Observed transcript may be incomplete.'));
    assert.ok(rendered().includes('Some transcript content was lost.'));
    assert.ok(rendered().includes('Call was interrupted.'));
    assert.ok(!rendered().includes('Assistant transcript missing.'));
    assert.ok(!rendered().includes('opaque-call'));
    assert.equal(button('Generate summary'),undefined,'no available explicit summary route');
    assert.equal(tree.root.findAllByType('script').length,0);
    assert.equal(tree.root.findAll(n=>n.props.dangerouslySetInnerHTML!==undefined).length,0);
    retainedCallId='replacement-call';
    await act(async()=>{intervalCallback?.();await flush();});
    assert.ok(!rendered().includes('fixture-private'),'a newer retained call invalidates the old view');
    assert.ok(button('View last call transcript'));
    await click('View last call transcript');
    assert.ok(rendered().includes('fixture-private'));
    assert.ok(expireView,'backward wall clock adjustment cannot extend remaining server TTL');
    retainedCallId=null;
    await act(async()=>{expireView!();intervalCallback?.();await flush();});
    assert.ok(!rendered().includes('fixture-private'),'local view expires no later than server TTL');
    assert.ok(!button('View last call transcript'));
    assert.ok(button('Disable and clear transcript')?.children.includes('Disable'));
    retainedCallId='next-call'; // another captured call
    await act(async()=>{intervalCallback?.();await flush();});
    await click('View last call transcript');
    assert.ok(rendered().includes('fixture-private'));
    await click('Disable and clear transcript');
    assert.deepEqual(consents,[true,false]);
    assert.ok(button('Enable transcript for next call')?.children.includes('Enable'));
    assert.ok(!button('Disable and clear transcript'));
    assert.ok(!button('View last call transcript'));
    assert.ok(!rendered().includes('fixture-private'));
    assert.equal(reads,3);
    assert.ok(!JSON.stringify([...stored]).includes('fixture-private'),'no browser persistence');
  } finally {
    Date.now=originalNow;
    fakeWindow.setTimeout=originalTimeout;
    if(tree) await act(async()=>tree.unmount());
  }
});

test('transcript response and controls cannot outlive paired authority or current Voice scope', async () => {
  const root='/api/telegram-account/onboarding';
  const json=(value:unknown)=>new Response(JSON.stringify(value),{headers:{'Content-Type':'application/json'}});
  let owner=42;
  let generation=1;
  let voiceAllowed=true;
  let reads=0;
  let consentWrites=0;
  let resolveRead:((r:Response)=>void)|undefined;
  let oldSignal:AbortSignal|null|undefined;
  const transcript=()=>json({enabled:true,summary_route:null,last:{
    call_id:'scope-private',turns:[{role:'caller',sequence:1,text:'scope-private transcript',finalized:true}],
    gap:false,interrupted:false,missing_caller:false,missing_assistant:true,coverage_unknown:true,summary_attempt:null,
  },expires_in_secs:60});
  globalThis.fetch=async(input,init)=>{
    const path=new URL(String(input),'http://localhost:42617').pathname;
    if(path==='/api/agents/available') return json({agents:[{alias:'agent',enabled:true}]});
    if(path===root+'/status') return json({
      phase:'connected',setup_id:null,prompt:null,prompt_id:null,qr_matrix:null,
      candidate:{alias:'personal',agent:'agent',self_id:11,owner_id:owner,owner_chat_id:owner,account_generation:generation,voice_provider:'gpt_live.personal'},
      verified_username:null,chat_allowed:true,voice_allowed:voiceAllowed,voice_available:voiceAllowed,voice_restart_required:false,
      transcript:voiceAllowed ? {enabled:true,last_call_id:"scope-private"} : null,
    });
    if(path===root+'/transcript'){
      reads++;
      if(reads===1){oldSignal=init?.signal;return new Promise<Response>(resolve=>{resolveRead=resolve;});}
      return transcript();
    }
    assert.equal(path,root+'/transcript-consent');
    consentWrites++;
    return new Response(null,{status:204});
  };
  const flush=async()=>{for(let i=0;i<3;i++) await new Promise<void>(resolve=>setImmediate(resolve));};
  let tree!:ReactTestRenderer;
  await act(async()=>{tree=create(createElement(TelegramAccountOnboarding));await flush();});
  try {
    const button=(label:string)=>tree.root.findAllByType('button').find(n=>n.children.includes(label) || n.props['aria-label']===label);
    const rendered=()=>JSON.stringify(tree.toJSON());
    await act(async()=>{button('View last call transcript')!.props.onClick();await flush();});
    assert.ok(resolveRead);
    await act(async()=>{fakeWindow.dispatchEvent(new Event('zeroclaw-credentials-changed'));await flush();});
    assert.equal(oldSignal?.aborted,true);
    await act(async()=>{resolveRead!(transcript());await flush();});
    assert.ok(!rendered().includes('scope-private transcript'));
    await act(async()=>{button('View last call transcript')!.props.onClick();await flush();});
    assert.ok(rendered().includes('scope-private transcript'));
    assert.ok(rendered().includes('Assistant transcript missing.'));
    const oldDisable=button('Disable and clear transcript')!.props.onClick;
    generation++;
    await act(async()=>{intervalCallback?.();await flush();});
    assert.ok(!rendered().includes('scope-private transcript'));
    await act(async()=>{oldDisable();await flush();});
    assert.equal(consentWrites,0,'old enrollment cannot change new transcript consent');
    await act(async()=>{button('View last call transcript')!.props.onClick();await flush();});
    assert.ok(rendered().includes('scope-private transcript'));
    owner++;
    voiceAllowed=false;
    await act(async()=>{intervalCallback?.();await flush();});
    assert.ok(!rendered().includes('scope-private transcript'));
    assert.ok(!button('View last call transcript'));
    assert.equal(reads,3);
  } finally {
    await act(async()=>tree.unmount());
  }
});

test('last-call summary is one explicit bounded attempt and stale responses stay private', async () => {
  const root='/api/telegram-account/onboarding';
  const json=(value:unknown)=>new Response(JSON.stringify(value),{headers:{'Content-Type':'application/json'}});
  const route={provider_ref:'openai.personal',model:'summary-model',revision:'route-revision'};
  let generation=1;
  let captureEnabled=true;
  let reads=0;
  let writes=0;
  let attempted=false;
  let pending=false;
  let failed=false;
  let cleared=0;
  let resolveSummary:((response:Response)=>void)|undefined;
  let summarySignal:AbortSignal|null|undefined;
  const snapshot=()=>json({enabled:true,summary_route:route,last:{
    call_id:'summary-call',turns:[{role:'caller',sequence:1,text:'private observed fragment',finalized:false}],
    gap:true,interrupted:false,missing_caller:false,missing_assistant:true,coverage_unknown:true,
    summary_attempt:attempted?{provider_ref:route.provider_ref,model:route.model,result:pending||failed?null:'<script>private cached summary</script>',in_flight:pending}:null,
  },expires_in_secs:60});
  globalThis.fetch=async(input,init)=>{
    const path=new URL(String(input),'http://localhost:42617').pathname;
    if(path==='/api/agents/available') return json({agents:[{alias:'agent',enabled:true}]});
    if(path===root+'/status') return json({
      phase:'connected',setup_id:null,prompt:null,prompt_id:null,qr_matrix:null,
      candidate:{alias:'personal',agent:'agent',self_id:11,owner_id:42,owner_chat_id:42,account_generation:generation,voice_provider:'gpt_live.personal'},
      verified_username:null,chat_allowed:true,voice_allowed:true,voice_available:true,voice_restart_required:false,
      transcript:{enabled:captureEnabled,last_call_id:captureEnabled?'summary-call':null},
    });
    assert.equal(init?.cache,'no-store');
    if(path===root+'/transcript'){reads++;return snapshot();}
    if(path===root+'/transcript-consent'){
      assert.deepEqual(JSON.parse(String(init?.body)),{allow_transcript:false});
      cleared++;captureEnabled=false;
      return new Response(null,{status:204});
    }
    assert.equal(path,root+'/transcript-summary');
    assert.equal(init?.method,'POST');
    assert.deepEqual(JSON.parse(String(init?.body)),{call_id:'summary-call',...route});
    assert.ok(init?.signal);
    writes++;
    attempted=true;pending=true;summarySignal=init?.signal;
    return new Promise<Response>(resolve=>{resolveSummary=resolve;});
  };
  const flush=async()=>{for(let i=0;i<3;i++) await new Promise<void>(resolve=>setImmediate(resolve));};
  let tree!:ReactTestRenderer;
  await act(async()=>{tree=create(createElement(TelegramAccountOnboarding));await flush();});
  try {
    const button=(label:string)=>tree.root.findAllByType('button').find(n=>n.children.includes(label) || n.props['aria-label']===label);
    const rendered=()=>JSON.stringify(tree.toJSON());
    const click=async(label:string)=>act(async()=>{button(label)!.props.onClick();await flush();});
    assert.equal(writes,0);
    await click('View last call transcript');
    assert.equal(writes,0);
    assert.equal(reads,1);
    assert.ok(rendered().includes('openai.personal'));
    assert.ok(rendered().includes('summary-model'));
    assert.ok(rendered().includes('may incur charges'));
    assert.ok(rendered().includes('Partial'));
    const submit=button('Generate summary')!.props.onClick;
    await act(async()=>{submit();submit();await flush();});
    assert.equal(writes,1,'double-click does not issue a second summary');
    assert.ok(resolveSummary);
    pending=false;
    await act(async()=>{resolveSummary!(snapshot());await flush();});
    assert.ok(rendered().includes('private cached summary'));
    assert.equal(tree.root.findAllByType('script').length,0);
    assert.equal(button('Generate summary'),undefined);
    await click('View last call transcript');
    assert.equal(writes,1,'reread only retrieves cached result');
    assert.ok(rendered().includes('private cached summary'));
    // New enrolled account with a distinct local authority and fresh snapshot.
    generation++;attempted=false;
    await act(async()=>{intervalCallback?.();await flush();});
    assert.ok(!rendered().includes('private cached summary'));
    await click('View last call transcript');
    await act(async()=>{button('Generate summary')!.props.onClick();await flush();});
    assert.equal(writes,2);
    await act(async()=>{fakeWindow.dispatchEvent(new Event('zeroclaw-credentials-changed'));await flush();});
    assert.equal(summarySignal?.aborted,true);
    pending=false;
    await act(async()=>{resolveSummary!(snapshot());await flush();});
    assert.ok(!rendered().includes('private cached summary'),'old response cannot repopulate current scope');
    assert.equal(writes,2);
    // After reauthorization, explicitly read a fresh snapshot and make an
    // attempt whose result is not confirmed. No retry is triggered.
    generation++;attempted=false;failed=true;
    await act(async()=>{intervalCallback?.();await flush();});
    await click('View last call transcript');
    await act(async()=>{button('Generate summary')!.props.onClick();await flush();});
    assert.equal(writes,3);
    pending=false;
    await act(async()=>{resolveSummary!(new Response(null,{status:409}));await flush();});
    assert.ok(rendered().includes('No summary result was confirmed.'));
    assert.equal(button('Generate summary'),undefined);
    await click('View last call transcript');
    assert.ok(rendered().includes('No summary result was confirmed.'));
    assert.equal(writes,3,'rereading a failed attempt does not retry it');
    generation++;attempted=false;failed=false;
    await act(async()=>{intervalCallback?.();await flush();});
    await click('View last call transcript');
    const staleView=button('View last call transcript')!.props.onClick;
    const previousReads=reads;
    await act(async()=>{button('Generate summary')!.props.onClick();await flush();});
    assert.equal(writes,4);
    assert.equal(button('View last call transcript')!.props.disabled,true);
    assert.ok(!button('Enable transcript for next call'));
    await act(async()=>{staleView();await flush();});
    assert.equal(reads,previousReads,'pending summary cannot be aborted by a redundant read');
    assert.equal(summarySignal?.aborted,false,'redundant controls do not abort model request');
    assert.ok(button('Disable and clear transcript'),'pending model request must not block revocation');
    await click('Disable and clear transcript');
    assert.equal(cleared,1);
    assert.equal(summarySignal?.aborted,true);
    pending=false;
    await act(async()=>{resolveSummary!(snapshot());await flush();});
    assert.ok(!rendered().includes('private cached summary'),'late model result cannot resurrect cleared view');
    assert.equal(writes,4);
    generation++;attempted=false;captureEnabled=true;
    await act(async()=>{intervalCallback?.();await flush();});
    await click('View last call transcript');
    const staleGenerate=button('Generate summary')!.props.onClick;
    Object.defineProperty(document,'visibilityState',{value:'hidden',configurable:true});
    await act(async()=>{document.dispatchEvent(new Event('visibilitychange'));await flush();});
    await act(async()=>{staleGenerate();await flush();});
    assert.equal(writes,4,'a queued click after the view was retired cannot submit private input');
    assert.ok(!rendered().includes('private observed fragment'));
  } finally {
    Object.defineProperty(document,'visibilityState',{value:'visible',configurable:true});
    await act(async()=>tree.unmount());
  }
});
