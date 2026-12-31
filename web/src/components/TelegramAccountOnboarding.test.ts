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
    if (path === root + '/status') return json({phase, alias:phase === 'idle'?null:'personal', setup_id:phase === 'idle'?null:'setup2', qr_matrix:phase === 'qr'?matrix:null, prompt:phase==='login'?'password':null, prompt_id:phase==='login'?'prompt2':null, candidate:null, verified_identity:null, chat_allowed:false});
    if (path === root + '/preview') return json({alias:'personal',agent:'agent',native_library:'/trusted/libtdjson.dylib',native_digest:'a'.repeat(64),existing:false,resumable:false,saved_credentials:false,existing_api_id:null});
    if (path === root + '/begin' && init?.method === 'POST') { bodies.push(JSON.parse(String(init.body))); phase='qr'; return new Response(null,{status:204}); }
    if (path === root + '/cancel' && init?.method === 'POST') { bodies.push(JSON.parse(String(init.body))); phase='restart_required'; return new Response(null,{status:204}); }
    throw new Error('unexpected fixture route');
  };
  const flush = async () => { for(let i=0;i<3;i++) await new Promise<void>(resolve=>setImmediate(resolve)); };
  let tree!: ReactTestRenderer;
  await act(async()=>{tree=create(createElement(BindChannelForm,{channelType:'telegram_account', alias:'personal'})); await flush();});
  const submit = async () => act(async()=>{tree.root.findByType('form').props.onSubmit({preventDefault(){}}); await flush();});
  await submit();
  const input=(predicate:(props:Record<string,unknown>)=>boolean)=>tree.root.findAllByType('input').find(node=>predicate(node.props))!;
  await act(async()=>{
    input(p=>p.maxLength===65).props.onChange({target:{value:'42'}});
    input(p=>p.type==='number').props.onChange({target:{value:'123'}});
    input(p=>p.type==='password').props.onChange({target:{value:'b'.repeat(32)}});
    input(p=>p.type==='checkbox').props.onChange({target:{checked:true}});
  });
  await submit();
  assert.equal(bodies[0]?.login_method,'qr');
  assert.equal(bodies[0]?.owner_identity,'42');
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
      verified_identity:null,chat_allowed:false,voice_allowed:voiceAllowed,voice_available:voiceAllowed,voice_restart_required:pending,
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
  const button=(label:string)=>tree.root.findAllByType('button').find(n=>n.children.includes(label) || n.props['aria-label']===label);
  const click=async(label:string)=>act(async()=>{button(label)!.props.onClick();await flush();});
  const rendered=()=>JSON.stringify(tree.toJSON());
  assert.ok(button('Enable voice calls'));
  assert.ok(rendered().includes('Incoming calls from your verified contact are answered automatically'));
  assert.equal(calls.length,0,'no automatic consent');
  assert.ok(button('Enable chat'),'Chat remains independent');
  await click('Enable voice calls');
  assert.deepEqual(calls,[{path:root+'/voice-consent',body:{allow_voice:true}}]);
  assert.ok(rendered().includes('Voice consent saved. A restart is required before calls are available.'));
  assert.equal(button('Enable voice calls'),undefined);
  assert.ok(button('Disable voice calls'));
  await click('Disable voice calls');
  assert.deepEqual(calls[calls.length-1]?.body,{allow_voice:false});
  assert.ok(button('Enable chat'));
  await click('Enable voice calls');
  // The backend, not the button click, reports a currently installed provider.
  pending=false;voiceAllowed=true;
  await act(async()=>{intervalCallback?.();await flush();});
  assert.ok(button('Disable voice calls')?.children.includes('Disable'));
  // Explicit revocation remains available even if the reported provider is no longer selectable.
  provider='grok_live.other';
  await act(async()=>{intervalCallback?.();await flush();});
  await click('Disable voice calls');
  assert.deepEqual(calls.map(c=>c.body),[{allow_voice:true},{allow_voice:false},{allow_voice:true},{allow_voice:false}]);
  assert.equal(button('Enable voice calls'),undefined);
  assert.ok(button('Enable chat'));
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
      verified_identity:null,chat_allowed:true,voice_allowed:false,voice_available:false,voice_restart_required:false,
    });
    if(init?.method==='POST') {posts++;return new Response(null,{status:204});}
    throw new Error('unexpected local route');
  };
  const flush=async()=>{for(let i=0;i<3;i++) await new Promise<void>(resolve=>setImmediate(resolve));};
  let tree!:ReactTestRenderer;
  await act(async()=>{tree=create(createElement(TelegramAccountOnboarding));await flush();});
  const enable=()=>tree.root.findAllByType('button').find(n=>n.props['aria-label']==='Enable voice calls');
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
      candidate:{alias:'personal',agent:'agent',self_id:11,owner_id:42,owner_chat_id:42,account_generation:'9007199254740993',voice_provider:'gpt_live.personal'},
      verified_identity:null,chat_consent_after_binding:false,chat_allowed:true,voice_allowed:true,voice_available:true,voice_restart_required:false,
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
    return json({enabled,last:retainedCallId?{
      call_id:retainedCallId,turns:[
        {role:'caller',sequence:1,text:'fixture-private caller',finalized:true},
        {role:'assistant',sequence:2,text:'<script>fixture-private reply</script>',finalized:false},
      ],gap:true,interrupted:true,missing_caller:false,missing_assistant:false,coverage_unknown:true,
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
  let generation='9007199254740992';
  let voiceAllowed=true;
  let reads=0;
  let consentWrites=0;
  let resolveRead:((r:Response)=>void)|undefined;
  let oldSignal:AbortSignal|null|undefined;
  const transcript=()=>json({enabled:true,last:{
    call_id:'scope-private',turns:[{role:'caller',sequence:1,text:'scope-private transcript',finalized:true}],
    gap:false,interrupted:false,missing_caller:false,missing_assistant:true,coverage_unknown:true,
  },expires_in_secs:60});
  globalThis.fetch=async(input,init)=>{
    const path=new URL(String(input),'http://localhost:42617').pathname;
    if(path==='/api/agents/available') return json({agents:[{alias:'agent',enabled:true}]});
    if(path===root+'/status') return json({
      phase:'connected',setup_id:null,prompt:null,prompt_id:null,qr_matrix:null,
      candidate:{alias:'personal',agent:'agent',self_id:11,owner_id:owner,owner_chat_id:owner,account_generation:generation,voice_provider:'gpt_live.personal'},
      verified_identity:null,chat_consent_after_binding:false,chat_allowed:true,voice_allowed:voiceAllowed,voice_available:voiceAllowed,voice_restart_required:false,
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
    generation='9007199254740993';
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
