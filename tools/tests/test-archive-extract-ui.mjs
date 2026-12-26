#!/usr/bin/env node
/** Entpackdialog mit kontrollierter IPC; alle Pfade und Inhalte sind künstlich. */
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createServer } from "node:net";
import { once } from "node:events";
import { mkdir, readFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { chromium } from "playwright";
import { createBrowserCleanup, pythonCommand } from "../browser-cleanup.mjs";
const probe=createServer();probe.listen(0,"127.0.0.1");await once(probe,"listening");const port=probe.address().port;probe.close();await once(probe,"close");
const server=spawn(pythonCommand(),["tools/mock-ui-server.py","--port",String(port)],{cwd:new URL("../..",import.meta.url),stdio:["ignore","ignore","pipe"]});
// Der Server protokolliert jeden Assetzugriff. Ungelesenes stderr blockiert
// bei vielen Szenarien seinen HTTP-Handler statt einen Produktfehler zu zeigen.
let serverDiagnostics="";server.stderr.on("data",chunk=>{serverDiagnostics=(serverDiagnostics+chunk).slice(-8000);});
const cleanup=createBrowserCleanup(server);const url=`http://127.0.0.1:${port}`;
const evidence=process.env.DOPPELDECKER_ARCHIVE_EXTRACT_SCREENSHOTS||join(tmpdir(),"doppeldecker-archive-extract-check");
const extractWire=JSON.parse(await readFile(new URL("./archive-mutation-wire.json",import.meta.url))).extract;
const mock=`(() => {
const wire=${JSON.stringify(extractWire)};
const original=window.__TAURI__.core.invoke;
window.__EXTRACT_CALLS__=[];window.__EXTRACT_CONFIG__={};window.__EXTRACT_HOLDS__=[];window.__EXTRACT_PREVIEW_HOLDS__=[];let sequence=0;
window.__EXTRACT_PREVIEW__=request=>({source_root:request.root,source_path:request.sourcePath,target_dir:request.targetDir,catalog_complete:!window.__EXTRACT_CONFIG__.partial,
known_entries:98,files:6,directories:3,source_bytes:9437184,omitted_entries:2,commit_class:'assured',replace_best_effort:!!window.__EXTRACT_CONFIG__.weak,file_flush:true,directory_flush:true,
issues:Array.from({length:window.__EXTRACT_CONFIG__.few?2:95},(_,i)=>({path:i===0?'../außen.txt':i===1?'Typkonflikt/':'Ordner/'+('langerName-'.repeat(5))+i,reason:i===0?'Unsicherer Archivpfad':i===1?'Datei-/Ordner-Typkonflikt: bleibt unverändert':'Metadaten werden nicht wiederhergestellt',content_omitted:i<2})),
type_conflicts:window.__EXTRACT_CONFIG__.typeOnly?['/künstlich/ziel/Typkonflikt']:[],conflicts:window.__EXTRACT_CONFIG__.conflicts?['Text.txt']:[],conflict_details:window.__EXTRACT_CONFIG__.conflicts?[{path:request.targetDir+'/Text.txt',relative_name:'Text.txt',source_bytes:9,target_bytes:12,target_mtime:1}]:[]});
window.__TAURI__.core.invoke=async(command,args)=>{
 if(command==='scan_sftp_dir'&&window.__EXTRACT_CONFIG__.tarContextMenu){
 const listing=await original(command,args);
 return {...listing,entries:[{name:'Archiv.tar',is_file:true,is_dir:false,is_symlink:false,size:10240,mtime:1}]};
 }
 if(command==='list_operation_queue'&&window.__EXTRACT_QUEUE__)return window.__EXTRACT_QUEUE__;
 if(['approve_queue_entry','acknowledge_archive_extract_outcome'].includes(command)&&window.__EXTRACT_QUEUE__){window.__EXTRACT_CALLS__.push({command,args});if(command==='acknowledge_archive_extract_outcome'){window.__EXTRACT_QUEUE__.entries[0].state='Cancelled';window.__EXTRACT_QUEUE__.revision++;}return window.__EXTRACT_QUEUE__;}
 if(command==='preview_archive_entry'){window.__EXTRACT_CALLS__.push({command,args});await new Promise(resolve=>window.__EXTRACT_PREVIEW_HOLDS__.push(resolve));return {requestId:args.requestId,sessionId:args.sessionId,entryId:args.entryId,preview:{bytes:9,content:{kind:'text',text:'Verifiziert'},limitations:[]}};}
 if(command==='list_archive_directory')return {sessionId:args.sessionId,directoryId:args.directoryId,page:0,pageSize:100,totalRows:window.__EXTRACT_CONFIG__.showChild?1:0,breadcrumbs:[{directoryId:'root',label:'Archiv'},{directoryId:'virtual-dir',label:'B'}],rows:window.__EXTRACT_CONFIG__.showChild?[{rowId:'other-child',entryId:'other-child-entry',displayName:'Anderes Kind.bin',kind:'file',canPreview:false,issues:[]}]:[],catalog:{complete:true,entryCount:4,displayedEntryCount:4,problemCount:0}};
 if(command==='open_archive_read')return {requestId:args.requestId,sessionId:'reader-session',canExtract:true,canExtractFile:true,origin:window.__EXTRACT_CONFIG__.snapshot?window.__EXTRACT_CONFIG__.snapshotOrigin:null,listing:{sessionId:'reader-session',directoryId:'root',page:0,pageSize:100,totalRows:2,breadcrumbs:[{directoryId:'root',label:'Archiv'}],rows:[{rowId:'virtual',entryId:'virtual-entry',displayName:'nested.txt',kind:'file',canPreview:!!window.__EXTRACT_CONFIG__.previewable,issues:[]},{rowId:'folder',entryId:'dir-entry',directoryId:'virtual-dir',displayName:'B',kind:'directory',canPreview:false,issues:[]}],catalog:{format:args.request.path.endsWith('.tar')?'tar':'zip',complete:true,entryCount:2,displayedEntryCount:2,problemCount:0}}};
 if(['close_archive_read','cancel_archive_read'].includes(command)){window.__EXTRACT_CALLS__.push({command,args});return null;}
 if(!['prepare_archive_extract_selection','prepare_archive_extract','confirm_archive_extract','discard_archive_extract','cancel_sync'].includes(command))return original(command,args);
 window.__EXTRACT_CALLS__.push({command,args:structuredClone(args)});
 if(command==='cancel_sync')throw Error('Fremder Abbruch');
 if(command==='discard_archive_extract')return null;
 if(command==='prepare_archive_extract'||command==='prepare_archive_extract_selection'){
 const id='extract-preparation-'+(++sequence);const preview=window.__EXTRACT_PREVIEW__({...args.request,root:'/künstlich/quelle',sourcePath:window.__EXTRACT_CONFIG__.tar?'/künstlich/quelle/Archiv.tar':'/künstlich/quelle/Archiv.zip'});
 if(window.__EXTRACT_CONFIG__.tar)preview.format='tar';
 if(command==='prepare_archive_extract_selection'){
 const scope=args.request.entryId?'entry':args.request.directoryId==='root'?'all':'subtree';
 if(scope==='entry'){preview.selection=wire.response.binding.preview.selection;preview.relative_root='nested.txt';preview.selection_path='A/B/nested.txt';}
 if(scope==='subtree'){preview.selection={kind:'subtree',prefix:'A/B'};preview.relative_root='B';preview.selection_path='A/B';}
 if(window.__EXTRACT_CONFIG__.snapshot){preview.source_root='';preview.source_path='';preview.snapshot={...wire.response.binding.preview.snapshot,origin:window.__EXTRACT_CONFIG__.snapshotOrigin};preview.files=scope==='all'?2:1;preview.directories=scope==='entry'?0:2;preview.source_bytes=scope==='all'?18:9;preview.known_entries=scope==='all'?4:scope==='subtree'?2:1;preview.omitted_entries=0;preview.issues=[];}}
 if(window.__EXTRACT_CONFIG__.hold)await new Promise(resolve=>window.__EXTRACT_HOLDS__.push({resolve,request:args.request}));
 if(command==='prepare_archive_extract'&&args.request.provider!=='local'||args.request.targetProvider!=='local'&&(!args.request.target?.profileId||args.request.target.root!==args.request.targetDir))throw {code:'invalid_input',message:'ZIP-Entpacken unterstützt derzeit nur gebundene Archive und Zielprofile.'};
 if(!args.request.targetDir)throw {code:'invalid_input',message:'Quelle oder Ziel zeigt keinen geöffneten Ordner.'};
 if(window.__EXTRACT_CONFIG__.invalid)throw {code:'invalid_data',message:'Kein gültiges ZIP-Zentralverzeichnis.'};
 if(window.__EXTRACT_CONFIG__.useWireFixture)return {...wire.response,requestId:args.request.requestId};
 if(args.request.target){preview.target_dir='/private/artificial-extract/content';preview.conflicts=[];preview.conflict_details=[];preview.type_conflicts=[];}
 return {requestId:window.__EXTRACT_CONFIG__.foreign?'foreign':args.request.requestId,preparationId:id,binding:{digest:Array(32).fill(7),preview},uploadTarget:args.request.target?args.request.target.provider.toUpperCase()+' · '+args.request.target.root:null,uploadNotice:null};
 }
 if(window.__EXTRACT_CONFIG__.confirmHold)await new Promise(resolve=>window.__EXTRACT_CONFIRM_RELEASE__=resolve);
 if(window.__EXTRACT_CONFIG__.cacheMissing)throw {code:'not_found',message:'Momentaufnahme ist nicht mehr verfügbar; Archiv erneut öffnen.'};
 if(window.__EXTRACT_CONFIG__.drift)throw {code:'plan_drift',message:'Archiv oder Zielbestand geändert; bitte neu öffnen.'};
 return 'extract-queue-id';
};})();`;
let count=0;
try {
 for(let i=0;i<80;i++){try{if((await fetch(url)).ok)break;}catch{}await new Promise(r=>setTimeout(r,100));}
 const browser=await cleanup.launch(chromium,{headless:true});await mkdir(evidence,{recursive:true});
 const dialog=page=>page.getByRole('dialog',{name:'ZIP entpacken',exact:true});
 async function pageFor(config={},theme='light',width=1100){
 const page=await browser.newPage({viewport:{width,height:850}});const errors=[];page.on('pageerror',error=>errors.push(error.message));if(config.queueWideActions)await page.route("**/styles.css",async route=>{const response=await route.fetch();await route.fulfill({response,body:(await response.text())+'\n.queue-popover [data-queue-action="extract-ack"] { width: 264px; }\n'});});await page.route("**/mock-tauri.js",async route=>{const response=await route.fetch();await route.fulfill({response,body:(await response.text())+mock});});await page.goto(url+"?keyboard=1",{waitUntil:"networkidle"});await page.getByRole('listbox',{name:/Linke Dateiliste/}).waitFor();
 await page.evaluate(async({config,theme})=>{const {setTheme}=await import('/theme.js');setTheme(theme);Object.assign(window.__EXTRACT_CONFIG__,config,{snapshotOrigin:({sftp:'SFTP',ftps:'FTP/FTPS',webdav:'WebDAV',smb:'SMB'})[config.provider||'sftp']+' · /entfernt/Archiv.'+(config.tar?'tar':'zip')});
 window.__EXTRACT_PANES__={left:{provider:'local',path:'/künstlich/quelle',navigationRevision:1,tabs:{active:{id:'quelle-a'}}},right:{provider:'local',path:'/künstlich/ziel',navigationRevision:1,tabs:{active:{id:'ziel-a'}}}};
 if(config.targetProvider)Object.assign(window.__EXTRACT_PANES__.right,{provider:config.targetProvider,profileId:'target-profile',profileRevision:23,path:'/remote/Entpackziel'});
 if(config.snapshot)Object.assign(window.__EXTRACT_PANES__.left,{provider:config.provider||'sftp',profileId:'artificial-profile',profileRevision:17});
 window.__EXTRACT_SELECTION__=[{name:config.tar?'Archiv.tar':'Archiv.zip',is_file:true,is_symlink:false}];window.__EXTRACT_DOCK__=[];
 const {createArchiveExtractUi}=await import('/archive-extract-ui.js');window.__EXTRACT_UI__=createArchiveExtractUi({panes:window.__EXTRACT_PANES__,activeSide:()=> 'left',selectedEntries:()=>window.__EXTRACT_SELECTION__,blocked:()=>false,showDock:message=>window.__EXTRACT_DOCK__.push(message),showError:(title,error)=>window.__EXTRACT_DOCK__.push(error.message)});
 },{config,theme});return {page,errors};}
 async function open(page){await page.getByRole('listbox',{name:/Linke Dateiliste/}).focus();await page.evaluate(()=>window.__EXTRACT_UI__.open());await dialog(page).waitFor();}
 async function ready(page,partial=false){await dialog(page).getByRole('button',{name:partial?'Bekannten Teil entpacken':'Entpacken',exact:true}).waitFor({state:'visible'});await page.waitForFunction(()=>!document.querySelector('#modal .modal-buttons .primary')?.disabled);}
 async function calls(page,command){return page.evaluate(command=>window.__EXTRACT_CALLS__.filter(call=>call.command===command),command);}
 async function finish(page,errors){assert.deepEqual(errors,[]);await page.keyboard.press('Escape');await page.close();}
 async function test(name,body){await body();count++;console.log('OK '+name);}
 async function browse(page,format='ZIP'){await page.getByRole('listbox',{name:/Linke Dateiliste/}).focus();await page.evaluate(async()=>{const {createArchiveReadUi}=await import('/archive-read-ui.js');window.__READ_FOR_EXTRACT__=createArchiveReadUi({panes:window.__EXTRACT_PANES__,selectedEntries:()=>window.__EXTRACT_SELECTION__,showDock:()=>{},extractSelectionReady:(side,response)=>window.__EXTRACT_UI__.openPrepared(side,response)});window.__READ_FOR_EXTRACT__.open('left');});const view=page.getByRole('dialog',{name:format==='TAR'?'TAR-Inhalt · Archiv.tar':'ZIP-Inhalt · Archiv.zip',exact:true});await view.getByRole('option').first().waitFor();return view;}
 await test('Dateiauswahl übergibt ausschließlich eigene IDs und nutzt gebundene Vorbereitung trotz Vorschaugrenze',async()=>{
 const {page,errors}=await pageFor({few:true});const view=await browse(page);assert.equal(await view.getByRole('button',{name:'Geöffneten Ordner entpacken …'}).count(),0);await view.getByRole('option').first().click();await view.getByRole('button',{name:'Datei entpacken …'}).click();await ready(page);const prepared=(await calls(page,'prepare_archive_extract_selection'))[0].args.request;assert.deepEqual(Object.keys(prepared).sort(),['entryId','requestId','sessionId','targetDir','targetProvider'].sort());assert.equal(prepared.entryId,'virtual-entry');assert.equal(prepared.sessionId,'reader-session');assert.equal((await calls(page,'prepare_archive_extract')).length,0);assert.match(await dialog(page).innerText(),/Ausgewählte Datei: A\/B\/nested.txt/);assert.match(await dialog(page).innerText(),/Name im Zielordner:\s+nested.txt/);await dialog(page).getByRole('button',{name:'Entpacken',exact:true}).click();await page.waitForFunction(()=>window.__EXTRACT_DOCK__.length>0);assert.equal((await calls(page,'confirm_archive_extract'))[0].args.preparationId,'extract-preparation-1');await finish(page,errors);
 });
 await test('TAR-Dateiauswahl bietet Entpacken mit Quellen- und Inhaltsgrenze',async()=>{
 const {page,errors}=await pageFor({few:true,tar:true});const view=await browse(page,'TAR');
 await view.getByRole('option').first().click();await view.getByRole('button',{name:'Datei entpacken …'}).click();
 const dialog=page.getByRole('dialog',{name:'TAR entpacken',exact:true});
 await dialog.getByText(/TAR speichert keine Prüfsumme pro Datei/).waitFor();
 await dialog.getByRole('button',{name:'Entpacken',exact:true}).click();
 await page.waitForFunction(()=>window.__EXTRACT_DOCK__.length>0);
 assert.equal((await calls(page,'prepare_archive_extract_selection'))[0].args.request.entryId,'virtual-entry');
 assert.equal((await calls(page,'confirm_archive_extract')).length,1);await finish(page,errors);
 });
 await test('TAR im SFTP-Kontextmenü bereitet das ganze gebundene Archiv vor', async () => {
   const {page, errors} = await pageFor({few:true,tar:true,snapshot:true,tarContextMenu:true});
   const left = page.getByRole('listbox', {name:'Linke Dateiliste'});
   await left.click();
   await page.locator('#connection-list [data-protocol="sftp"][data-id="mock_sftp"]').click();
   await left.getByRole('option', {name:/Archiv\.tar/}).click();
   await page.keyboard.press('Shift+F10');
   await page.getByRole('menuitem', {name:'Archiv entpacken …', exact:true}).click();
   const extract = page.getByRole('dialog', {name:'TAR entpacken', exact:true});
   await extract.getByText(/Momentaufnahme von SFTP · \/entfernt\/Archiv\.tar/).waitFor();
   const request = (await calls(page, 'prepare_archive_extract_selection'))[0].args.request;
   assert.equal(request.directoryId, 'root');
   assert.equal(request.sessionId, 'reader-session');
   assert.equal(request.targetDir, '/mock/ziel');
   assert.equal((await calls(page, 'prepare_archive_extract')).length, 0);
   await finish(page, errors);
 });
 for(const [provider,theme,width] of [['sftp','light',1100],['ftps','dark',390],['webdav','light',390],['smb','dark',1100]])await test('Momentaufnahme '+provider+' bindet Dateiauswahl und sichtbare Herkunft '+width,async()=>{
 const {page,errors}=await pageFor({few:true,snapshot:true,conflicts:true,provider},theme,width);const view=await browse(page);
 assert.equal(await view.getByRole('button',{name:'Ganzes Archiv entpacken …',exact:true}).isDisabled(),false);
 await view.getByRole('option').first().click();await view.getByRole('button',{name:'Datei entpacken …',exact:true}).click();await ready(page);
 const request=(await calls(page,'prepare_archive_extract_selection'))[0].args.request;
 assert.deepEqual(Object.keys(request).sort(),['entryId','requestId','sessionId','targetDir','targetProvider'].sort());
 assert.match(await dialog(page).innerText(),/Momentaufnahme von (SFTP|FTP\/FTPS|WebDAV|SMB) · \/entfernt\/Archiv.zip/);
 assert.match(await dialog(page).innerText(),/Fehlt die Aufnahme beim Queue-Start/);
 await page.screenshot({path:evidence+'/snapshot-extract-'+provider+'-'+theme+'-'+width+'.png'});
 await dialog(page).getByRole('button',{name:'Entpacken',exact:true}).click();
 const conflicts=page.getByRole('dialog',{name:'Konflikte beim Entpacken',exact:true});
 await conflicts.getByText(/ZIP · Momentaufnahme von/).first().waitFor();
 await conflicts.getByRole('button',{name:'Überspringen',exact:true}).click();
 await page.waitForFunction(()=>window.__EXTRACT_DOCK__.length>0);assert.equal((await calls(page,'confirm_archive_extract')).length,1);
 assert.equal((await calls(page,'prepare_archive_extract')).length,0);await finish(page,errors);
 });
 for(const [scope,theme,width] of [['all','light',1100],['all','dark',390],['subtree','light',390],['subtree','dark',1100]])await test('Remote-Snapshot '+scope+' aus tiefem Ordner '+theme+' '+width,async()=>{
 const {page,errors}=await pageFor({few:true,snapshot:true,showChild:true,provider:'webdav'},theme,width);const view=await browse(page);await view.getByRole('option').last().dblclick();await view.getByText('Anderes Kind.bin',{exact:true}).click();
 await view.getByRole('button',{name:scope==='all'?'Ganzes Archiv entpacken …':'Geöffneten Ordner entpacken …',exact:true}).click();await ready(page);
 const request=(await calls(page,'prepare_archive_extract_selection'))[0].args.request;assert.equal(request.directoryId,scope==='all'?'root':'virtual-dir');assert.equal('entryId' in request,false);assert.equal(request.sessionId,'reader-session');assert.equal((await calls(page,'prepare_archive_extract')).length,0);
 const text=await dialog(page).innerText();assert.match(text,/Momentaufnahme von WebDAV/);assert.match(text,scope==='all'?/Ganzes Archiv/:/Geöffneter Ordner samt Inhalt: A\/B/);if(scope==='subtree')assert.match(text,/Name im Zielordner:\s+B/);assert.match(text,/Fehlt die Aufnahme beim Queue-Start/);
 await page.screenshot({path:evidence+'/snapshot-scope-'+scope+'-'+theme+'-'+width+'.png'});await dialog(page).getByRole('button',{name:'Entpacken',exact:true}).click();await page.waitForFunction(()=>window.__EXTRACT_DOCK__.length>0);assert.equal((await calls(page,'confirm_archive_extract')).length,1);await finish(page,errors);
 });
 await test('Ganzarchivvorbereitung hält Browser bis Bindung und frühes Escape verwirft späte Antwort',async()=>{
 const {page,errors}=await pageFor({snapshot:true,hold:true,few:true});const view=await browse(page);await view.getByRole('button',{name:'Ganzes Archiv entpacken …',exact:true}).click();await page.waitForFunction(()=>window.__EXTRACT_HOLDS__.length===1);assert.equal(await view.isVisible(),true);assert.equal((await calls(page,'close_archive_read')).length,0);
 const request=(await calls(page,'prepare_archive_extract_selection'))[0].args.request;await page.keyboard.press('Escape');assert.ok((await calls(page,'discard_archive_extract')).some(call=>call.args.preparationId===request.requestId));await page.evaluate(()=>window.__EXTRACT_HOLDS__[0].resolve());await page.waitForFunction(()=>window.__EXTRACT_CALLS__.some(call=>call.command==='discard_archive_extract'&&call.args.preparationId==='extract-preparation-1'));assert.equal(await dialog(page).count(),0);assert.equal((await calls(page,'confirm_archive_extract')).length,0);await finish(page,errors);
 });
 for(const scope of ['all','subtree'])await test('Snapshot '+scope+' nennt bereinigte Aufnahme vor Ausführung ohne neuen Quellabruf',async()=>{
 const {page,errors}=await pageFor({snapshot:true,cacheMissing:true,few:true});const view=await browse(page);if(scope==='subtree'){await view.getByRole('option').last().dblclick();await view.getByText('Dieser virtuelle Ordner ist leer.').waitFor();}await view.getByRole('button',{name:scope==='all'?'Ganzes Archiv entpacken …':'Geöffneten Ordner entpacken …',exact:true}).click();await ready(page);await dialog(page).getByRole('button',{name:'Entpacken',exact:true}).click();await dialog(page).getByText(/Momentaufnahme ist nicht mehr verfügbar; Archiv erneut öffnen/).waitFor();assert.equal((await calls(page,'prepare_archive_extract')).length,0);assert.equal((await calls(page,'prepare_archive_extract_selection')).length,1);assert.equal((await calls(page,'confirm_archive_extract')).length,1);await finish(page,errors);
 });
 await test('Snapshot-Teilkatalog behält beim Ganzarchiv die ausdrückliche Teilbestätigung',async()=>{
 const {page,errors}=await pageFor({snapshot:true,partial:true,few:true});const view=await browse(page);await view.getByRole('button',{name:'Ganzes Archiv entpacken …',exact:true}).click();await ready(page,true);assert.match(await dialog(page).innerText(),/Teilkatalog: Nur der bekannte/);await dialog(page).getByRole('button',{name:'Bekannten Teil entpacken',exact:true}).click();await page.waitForFunction(()=>window.__EXTRACT_DOCK__.length>0);assert.equal((await calls(page,'confirm_archive_extract'))[0].args.allowPartial,true);await finish(page,errors);
 });
 for(const [scope,targetProvider,snapshot,theme,width] of [['all','sftp',false,'light',800],['entry','ftps',true,'dark',390],['subtree','webdav',true,'light',390],['all','smb',true,'dark',800]])await test('Entpacken und Upload '+scope+' nach '+targetProvider,async()=>{
 const {page,errors}=await pageFor({few:true,snapshot,targetProvider,useWireFixture:scope==='entry'},theme,width);
 if(scope==='all'&&!snapshot){await open(page);}else{const view=await browse(page);if(scope==='entry'){await view.getByRole('option').first().click();await view.getByRole('button',{name:'Datei entpacken …',exact:true}).click();}else if(scope==='subtree'){await view.getByRole('option').filter({hasText:'B'}).dblclick();await view.getByRole('button',{name:'Geöffneten Ordner entpacken …',exact:true}).click();}else await view.getByRole('button',{name:'Ganzes Archiv entpacken …',exact:true}).click();}
 await dialog(page).getByRole('button',{name:'Entpacken und hochladen',exact:true}).waitFor();
 assert.match(await dialog(page).innerText(),/remote\/Entpackziel/);assert.doesNotMatch(await dialog(page).innerText(),/private\/artificial-extract/);assert.match(await dialog(page).innerText(),/Zielkonflikte werden vor dem Upload entschieden/);
 assert.equal(await dialog(page).evaluate(element=>element.scrollWidth<=element.clientWidth),true);
 await page.screenshot({path:evidence+'/extract-upload-'+scope+'-'+targetProvider+'-'+theme+'-'+width+'.png'});
 const command=scope==='all'&&!snapshot?'prepare_archive_extract':'prepare_archive_extract_selection';const request=(await calls(page,command))[0].args.request;
 assert.deepEqual(request.target,{provider:targetProvider,root:'/remote/Entpackziel',profileId:'target-profile',profileRevision:23});
 if(scope==='all'&&!snapshot)assert.deepEqual(request,{...extractWire.request,requestId:request.requestId});
 if(scope==='entry'){
  assert.deepEqual(request,{...extractWire.selectionRequest,requestId:request.requestId});
  assert.match(await dialog(page).innerText(),/Ausgewählte Datei: A\/B\/nested.txt/);
  await dialog(page).getByText('Momentaufnahme von '+extractWire.response.binding.preview.snapshot.origin,{exact:true}).waitFor();
 }
 await dialog(page).getByRole('button',{name:'Entpacken und hochladen',exact:true}).click();await page.waitForFunction(()=>window.__EXTRACT_DOCK__.length>0);
 const confirmation=(await calls(page,'confirm_archive_extract'))[0].args;assert.deepEqual(Object.keys(confirmation).sort(),['preparationId','overwrite','allowPartial'].sort());assert.equal(confirmation.overwrite,false);assert.equal((await calls(page,'prepare_archive_extract')).length,command==='prepare_archive_extract'?1:0);await finish(page,errors);
 });
 await test('Fehlendes Zielprofil bleibt auch bei Snapshot-Ganzarchiv ohne Einreihung',async()=>{
 const {page,errors}=await pageFor({snapshot:true,few:true});await page.evaluate(()=>window.__EXTRACT_PANES__.right.provider='webdav');const view=await browse(page);await view.getByRole('button',{name:'Ganzes Archiv entpacken …',exact:true}).click();await view.getByText(/ZIP-Entpacken unterstützt derzeit nur gebundene Archive und Zielprofile/).waitFor();assert.equal((await calls(page,'close_archive_read')).length,0);assert.equal((await calls(page,'confirm_archive_extract')).length,0);await finish(page,errors);
 });
 await test('Geöffneter Nichtrootordner bindet Ordner-ID unabhängig von Kinderauswahl',async()=>{
 const {page,errors}=await pageFor({few:true});const view=await browse(page);await view.getByRole('option').last().dblclick();await view.getByText('Dieser virtuelle Ordner ist leer.').waitFor();await view.getByRole('button',{name:'Geöffneten Ordner entpacken …'}).click();await ready(page);const request=(await calls(page,'prepare_archive_extract_selection'))[0].args.request;assert.equal(request.directoryId,'virtual-dir');assert.equal('entryId' in request,false);assert.match(await dialog(page).innerText(),/Geöffneter Ordner samt Inhalt: A\/B/);await finish(page,errors);
 });
 await test('Auswahlvorbereitung frühes Escape und spätes A nach neuem Browser B',async()=>{
 const {page,errors}=await pageFor({few:true,hold:true});let view=await browse(page);await view.getByRole('option').first().click();await view.getByRole('button',{name:'Datei entpacken …'}).click();await page.waitForFunction(()=>window.__EXTRACT_HOLDS__.length===1);const id=(await calls(page,'prepare_archive_extract_selection'))[0].args.request.requestId;await page.keyboard.press('Escape');assert.ok((await calls(page,'discard_archive_extract')).some(c=>c.args.preparationId===id));view=await browse(page);await view.getByRole('option').first().click();await page.evaluate(()=>window.__EXTRACT_HOLDS__[0].resolve());await page.waitForFunction(()=>window.__EXTRACT_CALLS__.some(c=>c.command==='discard_archive_extract'&&c.args.preparationId==='extract-preparation-1'));assert.equal(await view.isVisible(),true);assert.equal(await dialog(page).count(),0);await finish(page,errors);
 });
 await test('Zieltabwechsel während Auswahlvorbereitung annulliert eigene Anfrage und verwirft späte Antwort',async()=>{
 const {page,errors}=await pageFor({few:true,hold:true});const view=await browse(page);await view.getByRole('option').first().click();await view.getByRole('button',{name:'Datei entpacken …'}).click();await page.waitForFunction(()=>window.__EXTRACT_HOLDS__.length===1);const id=(await calls(page,'prepare_archive_extract_selection'))[0].args.request.requestId;await page.evaluate(()=>window.__EXTRACT_PANES__.right.tabs.active.id='other');await page.waitForFunction(id=>window.__EXTRACT_CALLS__.some(c=>c.command==='discard_archive_extract'&&c.args.preparationId===id),id);await page.evaluate(()=>window.__EXTRACT_HOLDS__[0].resolve());await page.waitForFunction(()=>window.__EXTRACT_CALLS__.some(c=>c.command==='discard_archive_extract'&&c.args.preparationId==='extract-preparation-1'));assert.equal(await dialog(page).count(),0);assert.equal((await calls(page,'confirm_archive_extract')).length,0);await finish(page,errors);
 });
 await test('Eigene Vorschau endet vollständig vor Auswahlbindung; kein gestapelter Inhaltsread',async()=>{
 const {page,errors}=await pageFor({few:true,previewable:true});const view=await browse(page);await view.getByRole('option').first().click();await view.getByRole('button',{name:'Vorschau (F3)'}).click();await page.waitForFunction(()=>window.__EXTRACT_PREVIEW_HOLDS__.length===1);await view.getByRole('button',{name:'Datei entpacken …'}).click();assert.equal((await calls(page,'prepare_archive_extract_selection')).length,0);const read=(await calls(page,'preview_archive_entry'))[0];assert.ok((await calls(page,'cancel_archive_read')).some(c=>c.args.requestId===read.args.requestId));assert.equal(await page.evaluate(()=>document.activeElement.textContent),'Schließen');await page.evaluate(()=>window.__EXTRACT_PREVIEW_HOLDS__[0]());await ready(page);assert.equal((await calls(page,'prepare_archive_extract_selection')).length,1);await finish(page,errors);
 });
 await test('Fremde Auswahlantwort wird verworfen und zeigt keinen ausführbaren Dialog',async()=>{
 const {page,errors}=await pageFor({few:true,foreign:true});const view=await browse(page);await view.getByRole('option').first().click();await view.getByRole('button',{name:'Datei entpacken …'}).click();await view.getByText('Die Entpackantwort gehört zu einer anderen Anfrage.').waitFor();assert.equal(await dialog(page).count(),0);assert.ok((await calls(page,'discard_archive_extract')).some(c=>c.args.preparationId==='extract-preparation-1'));await finish(page,errors);
 });
 for(const [theme,width,kind] of [['light',1100,'entry'],['dark',390,'entry'],['light',1100,'subtree'],['dark',390,'subtree']])await test('Auswahlansicht '+kind+' '+theme+' '+width,async()=>{
 const {page,errors}=await pageFor({few:true,partial:true},theme,width);const view=await browse(page);
 if(kind==='entry'){await view.getByRole('option').first().click();}else{await view.getByRole('option').last().dblclick();await view.getByText('Dieser virtuelle Ordner ist leer.').waitFor();}
 await page.mouse.move(0,0);await page.screenshot({path:evidence+'/selection-browser-'+kind+'-'+theme+'-'+width+'.png'});
 await view.getByRole('button',{name:kind==='entry'?'Datei entpacken …':'Geöffneten Ordner entpacken …'}).click();await ready(page,true);assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);assert.equal(await dialog(page).locator('[style]').count(),0);assert.match(await dialog(page).innerText(),kind==='entry'?/Ausgewählte Datei: A\/B\/nested.txt/:/Geöffneter Ordner samt Inhalt: A\/B/);await page.mouse.move(0,0);await page.screenshot({path:evidence+'/selection-effect-'+kind+'-'+theme+'-'+width+'.png'});await dialog(page).getByRole('button',{name:'Bekannten Teil entpacken'}).click();await page.waitForFunction(()=>window.__EXTRACT_DOCK__.length>0);assert.equal((await calls(page,'confirm_archive_extract'))[0].args.allowPartial,true);await finish(page,errors);
 });
 await test('Automatische Metadatenvorbereitung, exakte ID/Wahl und kein Vorschaugrößenlimit',async()=>{
 const {page,errors}=await pageFor({few:true});await open(page);await ready(page);assert.equal((await calls(page,'prepare_archive_extract')).length,1);const direct=(await calls(page,'prepare_archive_extract'))[0].args.request;assert.equal(direct.provider,'local');assert.equal(direct.sourcePath,'/künstlich/quelle/Archiv.zip');assert.equal('sessionId' in direct,false);assert.equal(await dialog(page).getByRole('button',{name:/Vorschau erstellen/}).count(),0);const linux=await page.evaluate(()=>document.documentElement.dataset.platform==='linux');assert.match(await dialog(page).innerText(),linux?/9,0 MiB/:/9,4 MB/);
 await dialog(page).getByRole('button',{name:'Entpacken',exact:true}).click();await page.waitForFunction(()=>window.__EXTRACT_DOCK__.length>0);const confirmed=await calls(page,'confirm_archive_extract');assert.deepEqual(confirmed[0].args,{preparationId:'extract-preparation-1',overwrite:false,allowPartial:false});assert.equal((await calls(page,'cancel_sync')).length,0);await finish(page,errors);
 });
 await test('Frühes Escape und verspätetes A nach B erhalten B',async()=>{
 const {page,errors}=await pageFor({hold:true});await open(page);await page.waitForFunction(()=>window.__EXTRACT_HOLDS__.length===1);const first=(await calls(page,'prepare_archive_extract'))[0].args.request.requestId;await page.keyboard.press('Escape');assert.equal((await calls(page,'discard_archive_extract'))[0].args.preparationId,first);
 await open(page);await page.waitForFunction(()=>window.__EXTRACT_HOLDS__.length===2);await page.evaluate(()=>window.__EXTRACT_HOLDS__[1].resolve());await ready(page);await page.evaluate(()=>window.__EXTRACT_HOLDS__[0].resolve());await page.waitForFunction(()=>window.__EXTRACT_CALLS__.some(c=>c.command==='discard_archive_extract'&&c.args.preparationId==='extract-preparation-1'));await dialog(page).getByRole('button',{name:'Entpacken',exact:true}).click();await page.waitForFunction(()=>window.__EXTRACT_DOCK__.length);assert.equal((await calls(page,'confirm_archive_extract'))[0].args.preparationId,'extract-preparation-2');await finish(page,errors);
 });
 for(const drift of ['selection','source','target','tab'])await test('Veraltete Vorbereitung verworfen bei '+drift,async()=>{
 const {page,errors}=await pageFor({hold:true});await open(page);await page.waitForFunction(()=>window.__EXTRACT_HOLDS__.length===1);await page.evaluate(drift=>{if(drift==='selection')window.__EXTRACT_SELECTION__=[{name:'Anders.zip',is_file:true}];if(drift==='source')window.__EXTRACT_PANES__.left.navigationRevision++;if(drift==='target')window.__EXTRACT_PANES__.right.path='/anderes-ziel';if(drift==='tab')window.__EXTRACT_PANES__.right.tabs.active.id='ziel-b';window.__EXTRACT_HOLDS__[0].resolve();},drift);await dialog(page).getByText(/Auswahl oder Pane-Ziel geändert/).waitFor();assert.equal(await dialog(page).getByRole('button',{name:'Entpacken',exact:true}).isDisabled(),true);assert.equal((await calls(page,'confirm_archive_extract')).length,0);await finish(page,errors);
 });
 await test('Teilkatalog erlaubt ausschließlich sichtbare Teilaktion',async()=>{
 const {page,errors}=await pageFor({partial:true});await open(page);await ready(page,true);assert.equal(await dialog(page).getByRole('button',{name:'Entpacken',exact:true}).count(),0);await dialog(page).getByRole('button',{name:'Bekannten Teil entpacken',exact:true}).click();await page.waitForFunction(()=>window.__EXTRACT_DOCK__.length);assert.equal((await calls(page,'confirm_archive_extract'))[0].args.allowPartial,true);await finish(page,errors);
 });
 for(const choice of ['Ersetzen','Überspringen','Abbrechen'])await test('Echte Dateikonflikte '+choice+' und Typkonflikt sichtbar',async()=>{
 const {page,errors}=await pageFor({conflicts:true,few:true});await open(page);await ready(page);await dialog(page).getByRole('button',{name:'Entpacken',exact:true}).click();const conflict=page.getByRole('dialog',{name:'Konflikte beim Entpacken',exact:true});await conflict.waitFor();assert.match(await conflict.innerText(),/Typkonflikt/);await conflict.getByRole('button',{name:choice,exact:true}).click();if(choice==='Abbrechen'){await page.waitForTimeout(100);assert.equal((await calls(page,'confirm_archive_extract')).length,0);}else{await page.waitForFunction(()=>window.__EXTRACT_DOCK__.length);assert.equal((await calls(page,'confirm_archive_extract'))[0].args.overwrite,choice==='Ersetzen');}await finish(page,errors);
 });
 await test('Zieldrift im Konfliktdialog schließt nur eigene Entscheidung und reiht nichts ein',async()=>{
 const {page,errors}=await pageFor({conflicts:true,few:true});await open(page);await ready(page);await dialog(page).getByRole('button',{name:'Entpacken',exact:true}).click();await page.getByRole('dialog',{name:'Konflikte beim Entpacken',exact:true}).waitFor();await page.evaluate(()=>window.__EXTRACT_PANES__.right.tabs.active.id='anderer-tab');await page.getByRole('dialog').waitFor({state:'hidden'});assert.equal((await calls(page,'confirm_archive_extract')).length,0);assert.match((await page.evaluate(()=>window.__EXTRACT_DOCK__)).join(' '),/nicht eingereiht/);await finish(page,errors);
 });
 for(const choice of ['Überspringen','Abbrechen'])await test('Reiner Typkonflikt mit unabhängiger Datei '+choice,async()=>{
 const {page,errors}=await pageFor({typeOnly:true,few:true});await open(page);await ready(page);await dialog(page).getByRole('button',{name:'Entpacken',exact:true}).click();const conflict=page.getByRole('dialog',{name:'Konflikte beim Entpacken',exact:true});await conflict.getByText(/0 reguläre Dateikonflikte und 1 nicht ersetzbare/).waitFor();assert.equal(await conflict.getByRole('button',{name:'Ersetzen',exact:true}).count(),0);await conflict.getByRole('button',{name:choice,exact:true}).click();if(choice==='Überspringen'){await page.waitForFunction(()=>window.__EXTRACT_DOCK__.length);assert.equal((await calls(page,'confirm_archive_extract'))[0].args.overwrite,false);}else assert.equal((await calls(page,'confirm_archive_extract')).length,0);await finish(page,errors);
 });
 await test('Seitengrenze und Escape behalten Dialogfokus',async()=>{
 const {page,errors}=await pageFor();await open(page);await ready(page);await dialog(page).getByRole('button',{name:'Weiter',exact:true}).click();await dialog(page).getByRole('button',{name:'Weiter',exact:true}).click();assert.match(await dialog(page).innerText(),/Seite 3 von 3 · 95 Hinweise/);assert.equal(await page.evaluate(()=>document.getElementById('modal').contains(document.activeElement)),true);await page.keyboard.press('Escape');assert.equal(await page.evaluate(()=>document.activeElement.getAttribute('role')),'listbox');await finish(page,errors);
 });
 for(const mode of ['remoteSource','remoteTarget','missingTarget','invalid','foreign','drift'])await test('Konkreter Backend-/Bindungsfehler '+mode,async()=>{
 const {page,errors}=await pageFor({invalid:mode==='invalid',foreign:mode==='foreign',drift:mode==='drift'});await page.evaluate(mode=>{if(mode==='remoteSource')window.__EXTRACT_PANES__.left.provider='sftp';if(mode==='remoteTarget')window.__EXTRACT_PANES__.right.provider='sftp';if(mode==='missingTarget')window.__EXTRACT_PANES__.right.path='';},mode);await open(page);if(mode==='drift'){await ready(page);await dialog(page).getByRole('button',{name:'Entpacken',exact:true}).click();await dialog(page).getByText(/Archiv oder Zielbestand geändert/).waitFor();}else{await dialog(page).getByText(/unterstützt derzeit|keinen geöffneten|Kein gültiges|anderen Anfrage/).waitFor();assert.equal(await dialog(page).getByRole('button',{name:'Entpacken',exact:true}).isDisabled(),true);}await finish(page,errors);
 });
 await test('Menü und Kontext sind ohne ZIP-Endungsheuristik erreichbar',async()=>{
 const {page,errors}=await pageFor({few:true});await page.getByRole('listbox',{name:/Linke Dateiliste/}).getByRole('option',{name:/Alpha.txt/}).click({button:'right'});await page.getByRole('menuitem',{name:'ZIP entpacken …',exact:true}).click();await ready(page);await page.keyboard.press('Escape');await page.evaluate(()=>window.__MOCK_EMIT__('menu','archive_extract'));await ready(page);await finish(page,errors);
 });
 await test('Browserwurzel wird auch lokal vor dem Schließen gebunden, ohne direkten Quellpfadweg',async()=>{
 const {page,errors}=await pageFor({few:true});const view=await browse(page);await view.getByRole('option').last().dblclick();await view.getByText('Dieser virtuelle Ordner ist leer.').waitFor();await view.getByRole('button',{name:'Ganzes Archiv entpacken …',exact:true}).click();await ready(page);
 const prepared=(await calls(page,'prepare_archive_extract_selection'))[0].args.request;assert.equal(prepared.directoryId,'root');assert.equal(prepared.sessionId,'reader-session');assert.equal('entryId' in prepared,false);assert.equal('sourcePath' in prepared,false);assert.equal((await calls(page,'prepare_archive_extract')).length,0);assert.equal((await calls(page,'close_archive_read')).length,1);assert.match(await dialog(page).innerText(),/Ganzes Archiv/);await finish(page,errors);
 });
 await test('Enter hält Startfokus, früher Klickabbruch und spätes Confirm schließen keine fremde Queue',async()=>{
 const {page,errors}=await pageFor({hold:true});await open(page);await page.waitForFunction(()=>window.__EXTRACT_HOLDS__.length===1);assert.equal(await page.evaluate(()=>document.activeElement.textContent),'Abbrechen');await page.keyboard.press('Enter');await page.evaluate(()=>window.__EXTRACT_HOLDS__[0].resolve());await page.waitForTimeout(100);assert.equal((await calls(page,'confirm_archive_extract')).length,0);
 await page.evaluate(()=>{window.__EXTRACT_CONFIG__.hold=false;window.__EXTRACT_CONFIG__.confirmHold=true;});await open(page);await ready(page);await dialog(page).getByRole('button',{name:'Entpacken',exact:true}).focus();await page.keyboard.press('Enter');await page.waitForFunction(()=>window.__EXTRACT_CONFIRM_RELEASE__);await page.keyboard.press('Escape');await page.evaluate(()=>window.__EXTRACT_CONFIRM_RELEASE__());await page.waitForTimeout(100);assert.equal((await calls(page,'cancel_sync')).length,0);assert.equal(await page.getByRole('dialog',{name:'ZIP entpacken',exact:true}).count(),0);await finish(page,errors);
 });
 await test('Queue-Validierung benennt Entpacken und bindet den eigenen Fortschritt',async()=>{
 const {page,errors}=await pageFor({few:true});const labels=await page.evaluate(async()=>{const {createQueueUi}=await import('/queue-ui.js');const labels=[];const ui=createQueueUi({realRunActive:()=>false,showDock:()=>{},showError:()=>{},startFileProgress:(label,context)=>labels.push({label,context}),startSyncProgress:()=>{throw Error('Falsche Wirkung');}});ui.applySnapshot({revision:101,entries:[{operation_id:'validating-extract',attempts:2,state:'Validating',operation:{type:'ArchiveExtract'}}]});return labels;});assert.deepEqual(labels,[{label:'Prüfe ZIP und Entpackziel …',context:{operationId:'validating-extract',attempt:2}}]);await finish(page,errors);
 });
 await test('Queue behält Momentaufnahmequelle und nennt fehlenden Cache ohne Serverneuabruf',async()=>{
 const {page,errors}=await pageFor({few:true});await page.evaluate(()=>{
 const request={source_root:'',source_path:'',snapshot:{origin:'WebDAV · /entfernt/Archiv.zip'},target_dir:'/künstlich/ziel',options:{overwrite:false,allow_partial:false}};
 const preview=window.__EXTRACT_PREVIEW__({root:'',sourcePath:'',targetDir:request.target_dir});preview.snapshot=request.snapshot;preview.selection={kind:'entry'};preview.relative_root='nested.txt';preview.selection_path='A/B/nested.txt';preview.files=1;preview.directories=0;
 window.__EXTRACT_QUEUE__={version:31,revision:100,paused:false,stop_on_error:false,entries:[{operation_id:'snapshot-extract',operation:{type:'ArchiveExtract',request,expected:{digest:Array(32).fill(1),preview}},state:'Failed',attempts:1,progress:{},error:'Momentaufnahme ist nicht mehr verfügbar; Archiv erneut öffnen',error_code:'not_found'}]};window.__MOCK_EMIT__('queue-updated',window.__EXTRACT_QUEUE__);
 });await page.locator('#btn-queue').click();const popover=page.locator('#queue-popover');await popover.getByText(/Momentaufnahme von WebDAV · \/entfernt\/Archiv.zip/).waitFor();assert.equal(await popover.getByRole('button',{name:'Erneut versuchen',exact:true}).count(),0);
 await popover.getByRole('button',{name:'Entpackhinweise',exact:true}).click();const review=page.getByRole('dialog',{name:'Entpackumfang und Hinweise',exact:true});await review.getByText(/Momentaufnahme von WebDAV/).waitFor();assert.match(await review.innerText(),/Fehlt die Aufnahme beim Queue-Start/);assert.equal((await calls(page,'prepare_archive_extract')).length,0);await finish(page,errors);
 });
 await test('Queue zeigt Teilwirkung ohne Retry und bindet Driftbestätigung exakt',async()=>{
 const {page,errors}=await pageFor({few:true,conflicts:true});await page.evaluate(()=>{
 const request={source_root:'/künstlich/quelle',source_path:'/künstlich/quelle/Archiv.zip',target_dir:'/künstlich/ziel',options:{overwrite:true,allow_partial:false}};
 const preview=window.__EXTRACT_PREVIEW__({root:request.source_root,sourcePath:request.source_path,targetDir:request.target_dir});preview.selection={kind:'subtree',prefix:'A/B'};preview.relative_root='B';preview.selection_path='A/B';
 window.__EXTRACT_QUEUE__={version:30,revision:100,paused:false,stop_on_error:false,entries:[{operation_id:'own-extract',operation:{type:'ArchiveExtract',request,expected:{digest:Array(32).fill(1),preview}},state:'Failed',attempts:1,progress:{},error:'CRC fehlerhaft',error_code:'invalid_data',archive_extract_report:{files:1,directories:2,bytes:9,skipped:2,failed:1,unstarted:3,has_effect:true,recovery_paths:[]}}]};
 window.__MOCK_EMIT__('queue-updated',window.__EXTRACT_QUEUE__);
 });await page.locator('#btn-queue').click();const popover=page.locator('#queue-popover');await popover.getByText(/Entpackbilanz: 1 Dateien, 2 neue Ordner, 2 übersprungen, 1 fehlgeschlagen, 3 noch offen/).waitFor();assert.equal(await popover.getByRole('button',{name:'Erneut versuchen',exact:true}).count(),0);assert.match(await popover.innerText(),/Geöffneter Ordner samt Inhalt: A\/B/);assert.match(await popover.innerText(),/Zielname: B/);await popover.getByRole('button',{name:'Entpackhinweise',exact:true}).click();await page.getByRole('dialog',{name:'Entpackumfang und Hinweise',exact:true}).getByText('Geöffneter Ordner samt Inhalt: A/B',{exact:true}).waitFor();await page.keyboard.press('Escape');
 await page.evaluate(()=>{const queue=window.__EXTRACT_QUEUE__;queue.revision++;const entry=queue.entries[0];entry.state='AwaitingConfirmation';entry.attention={type:'ArchiveExtractChanged',reason:'Quelle geändert',confirmation:'bound',current:entry.operation.expected};window.__MOCK_EMIT__('queue-updated',queue);});
 await popover.getByRole('button',{name:'Plan bestätigen',exact:true}).click();const review=page.getByRole('dialog',{name:'Geändertes Entpacken bestätigen',exact:true});await review.getByText(/vorhandene Zieldatei.*ersetzt/).waitFor();await review.getByRole('button',{name:'Zieldateien ersetzen und entpacken',exact:true}).click();await page.waitForFunction(()=>window.__EXTRACT_CALLS__.some(c=>c.command==='approve_queue_entry'));const approved=(await calls(page,'approve_queue_entry'))[0];assert.equal(approved.args.operationId,'own-extract');assert.equal(approved.args.expectedAttention.confirmation,'bound');assert.equal(approved.args.effectsConfirmed,true);
 await page.evaluate(()=>{const queue=window.__EXTRACT_QUEUE__;queue.revision++;queue.entries[0].state='Failed';queue.entries[0].attention=null;window.__MOCK_EMIT__('queue-updated',queue);});await popover.getByRole('button',{name:'Bilanz geprüft und schließen',exact:true}).click();await page.getByRole('dialog',{name:'Entpackbilanz geprüft?',exact:true}).getByRole('button',{name:'Fortfahren',exact:true}).click();await page.waitForFunction(()=>window.__EXTRACT_CALLS__.some(c=>c.command==='acknowledge_archive_extract_outcome'));assert.deepEqual((await calls(page,'acknowledge_archive_extract_outcome'))[0].args,{operationId:'own-extract',effectsReviewed:true});assert.equal((await calls(page,'confirm_archive_extract')).length,0);await finish(page,errors);
 });
 for(const theme of ['light','dark'])await test('Strukturierter CRC-Fehler bleibt kurz und führt zur eigenen Queuebilanz '+theme,async()=>{
 const {page,errors}=await pageFor({few:true,queueWideActions:true},theme,1180);await page.evaluate(()=>{
 const request={source_root:'/künstlich/quelle',source_path:'/künstlich/quelle/CRC.zip',target_dir:'/künstlich/ziel',options:{overwrite:false,allow_partial:false}};
 const preview=window.__EXTRACT_PREVIEW__({root:request.source_root,sourcePath:request.source_path,targetDir:request.target_dir});
 const recoveryPath='/tmp/doppeldecker-kuenstlicher-entpacktest/native/linux/sandbox/ziel/CRC/.CRC.schlecht.txt.doppeldecker-fileop-tmp-'+('7c'.repeat(70));
 const message='CRC verification failed; BYTE_BALANCE_JSON '+JSON.stringify({last_progress:{current:'CRC.schlecht.txt',phase:'archive_extract_extracting'},known_actuals:{files:0,bytes:0,recovery_paths:[recoveryPath]}})+'; '+('erhaltener technischer Prüfpfad; '.repeat(80));
 window.__EXTRACT_QUEUE__={version:29,revision:101,paused:false,stop_on_error:false,entries:[{operation_id:'crc-extract',operation:{type:'ArchiveExtract',request,expected:{digest:Array(32).fill(1),preview}},state:'Failed',attempts:1,progress:{},error:message,error_code:'invalid_data',temp_recovery_paths:[recoveryPath],archive_extract_report:{files:0,directories:0,bytes:0,skipped:0,failed:1,unstarted:1,has_effect:false,recovery_paths:[recoveryPath]}}]};
 window.__MOCK_EMIT__('queue-updated',window.__EXTRACT_QUEUE__);
 window.__MOCK_EMIT__('fileop-error',{operationId:'crc-extract',attempt:1,operationKind:'archive_extract',affectedEndpoints:[],code:'invalid_data',message,recovery_paths:[recoveryPath]});
 });const dock=page.locator('#dock-summary');await dock.getByRole('button',{name:'Entpackbilanz in Queue öffnen',exact:true}).waitFor();assert.match(await dock.innerText(),/Archiv- oder Inhaltsprüfung/);assert.equal((await dock.innerText()).includes('BYTE_BALANCE_JSON'),false);assert.equal((await dock.innerText()).includes('unverändert'),false);assert.ok((await dock.boundingBox()).height<140);assert.equal(await dock.getByRole('button').getAttribute('data-operation-id'),'crc-extract');
 await dock.getByRole('button',{name:'Entpackbilanz in Queue öffnen',exact:true}).click();const popover=page.locator('#queue-popover');assert.equal(await page.evaluate(()=>document.activeElement.closest('[data-queue-id]')?.dataset.queueId),'crc-extract');assert.equal(await popover.getByRole('button',{name:'Erneut versuchen',exact:true}).count(),0);await dock.getByRole('button').evaluate(button=>button.dataset.operationId='foreign-window-id');await dock.getByRole('button').click();assert.equal(await page.evaluate(()=>document.activeElement.id),'queue-popover-close');await dock.getByRole('button').evaluate(button=>button.dataset.operationId='crc-extract');await dock.getByRole('button').click();assert.equal(await page.evaluate(()=>document.activeElement.closest('[data-queue-id]')?.dataset.queueId),'crc-extract');assert.equal(await popover.locator('details').getAttribute('open'),null);assert.equal((await popover.innerText()).includes('BYTE_BALANCE_JSON'),false);assert.match(await popover.innerText(),/doppeldecker-fileop-tmp/);const row=popover.locator('[data-queue-id="crc-extract"]');const main=row.locator('.quarantine-main');const actions=row.locator('.quarantine-actions');const geometry=await row.evaluate(row=>{const main=row.querySelector('.quarantine-main').getBoundingClientRect();const actions=row.querySelector('.quarantine-actions').getBoundingClientRect();return {mainWidth:main.width,rowWidth:row.clientWidth,mainBottom:main.bottom,actionsTop:actions.top,scrollWidth:row.scrollWidth,clientWidth:row.clientWidth};});assert.ok(geometry.mainWidth>=geometry.rowWidth-18,JSON.stringify(geometry));assert.ok(geometry.actionsTop>=geometry.mainBottom,JSON.stringify(geometry));assert.ok(geometry.scrollWidth<=geometry.clientWidth,JSON.stringify(geometry));assert.equal(Math.round((await actions.getByRole('button',{name:'Bilanz geprüft und schließen',exact:true}).boundingBox()).width),264);await popover.getByText('Vollständiger Entpackfehler',{exact:true}).click();assert.equal((await popover.locator('.operation-error-body').innerText()).includes('BYTE_BALANCE_JSON'),true);assert.ok((await popover.locator('.operation-error-body').boundingBox()).height<160);await popover.getByText('Vollständiger Entpackfehler',{exact:true}).click();await page.mouse.move(0,0);await page.waitForTimeout(180);await page.screenshot({path:`${evidence}/archive-extract-error-${theme}.png`});console.log('LAYOUT '+theme+' 1180 '+JSON.stringify(geometry));await page.setViewportSize({width:390,height:850});const narrow=await row.evaluate(row=>{const main=row.querySelector('.quarantine-main').getBoundingClientRect();const actions=row.querySelector('.quarantine-actions').getBoundingClientRect();return {mainWidth:main.width,rowWidth:row.clientWidth,mainBottom:main.bottom,actionsTop:actions.top,scrollWidth:row.scrollWidth,clientWidth:row.clientWidth};});assert.ok(narrow.mainWidth>=narrow.rowWidth-18,JSON.stringify(narrow));assert.ok(narrow.actionsTop>=narrow.mainBottom,JSON.stringify(narrow));assert.ok(narrow.scrollWidth<=narrow.clientWidth,JSON.stringify(narrow));assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);await page.screenshot({path:`${evidence}/archive-extract-error-${theme}-390.png`});console.log('LAYOUT '+theme+' 390 '+JSON.stringify(narrow));assert.deepEqual(errors,[]);await page.close();
 });
 for(const theme of ['light','dark'])for(const width of [1100,390])await test('Ansicht '+theme+' '+width,async()=>{
 const {page,errors}=await pageFor({partial:true},theme,width);await open(page);await ready(page,true);await page.mouse.move(0,0);await page.waitForTimeout(180);assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);assert.equal(await dialog(page).locator('[style]').count(),0);await page.screenshot({path:`${evidence}/archive-extract-${theme}-${width}.png`});await finish(page,errors);
 });
 console.log(`ZIP-Entpacken: ${count} Browserfälle grün. Screenshots: ${evidence}`);
} catch(error) {console.error(serverDiagnostics);throw error;} finally {await cleanup.close();}
