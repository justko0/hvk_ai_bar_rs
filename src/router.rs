use serde_json::{json,Value};
use std::{collections::HashMap,fs,sync::{Mutex,OnceLock},time::{Duration,Instant,SystemTime,UNIX_EPOCH}};
use crate::config::Config;

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Provider { Local, Gemini, OpenRouter, Groq, Cloudflare }
impl Provider {
    pub fn name(self)->&'static str {match self{Self::Local=>"Local",Self::Gemini=>"Gemini",Self::OpenRouter=>"OpenRouter",Self::Groq=>"Groq",Self::Cloudflare=>"Cloudflare"}}
    fn cap(self)->u64 {match self{Self::Local=>u64::MAX,Self::Gemini=>300,Self::OpenRouter=>50,Self::Groq=>100,Self::Cloudflare=>100}}
    fn rpm(self)->u64 {match self{Self::OpenRouter=>20,Self::Groq=>10,Self::Gemini=>10,Self::Cloudflare=>10,Self::Local=>u64::MAX}}
}
fn now()->u64{SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()}
static STATE:OnceLock<Mutex<Value>>=OnceLock::new();
fn state()->&'static Mutex<Value>{STATE.get_or_init(||Mutex::new(fs::read_to_string(crate::config::base_dir().join("ai_usage.json")).ok().and_then(|s|serde_json::from_str(&s).ok()).filter(|v: &Value|v.is_object()).unwrap_or_else(||json!({}))))}
fn save(v:&Value)->bool{let path=crate::config::base_dir().join("ai_usage.json");let tmp=path.with_extension("json.tmp");fs::write(&tmp,v.to_string()).and_then(|_|fs::rename(&tmp,&path)).is_ok()}
fn number(v:&Value,k:&str)->u64{v[k].as_u64().unwrap_or(0)}
fn reset(v:&mut Value,t:u64){if number(v,"day")!=t/86400||!v["providers"].is_object(){*v=json!({"day":t/86400,"providers":{}})}}
static MINUTES:OnceLock<Mutex<HashMap<&'static str,Vec<u64>>>>=OnceLock::new();
pub fn reserve(p:Provider)->bool{reserve_audio(p,0)}
pub fn reserve_audio(p:Provider,seconds:u64)->bool{
    let t=now();let mut s=state().lock().unwrap_or_else(|e|e.into_inner());reset(&mut s,t);
    let item=&mut s["providers"][p.name()];
    if !item.is_object(){*item=json!({});}
    if number(item,"attempts")>=p.cap()||number(item,"pause_until")>t{return false}
    if p==Provider::Local {let n=number(item,"attempts");item["attempts"]=json!(n.saturating_add(1));save(&s);return true} let mut times=MINUTES.get_or_init(||Mutex::new(HashMap::new())).lock().unwrap_or_else(|e|e.into_inner());
    let list=times.entry(p.name()).or_default();list.retain(|x|t.saturating_sub(*x)<60);
    if list.len() as u64>=p.rpm(){return false}
    if p==Provider::Groq && seconds>0{let today=number(item,"audio_seconds");let mut history=item["audio_hour"].as_array().cloned().unwrap_or_default();history.retain(|a|t.saturating_sub(a[0].as_u64().unwrap_or(0))<3600);let recent=history.iter().map(|a|a[1].as_u64().unwrap_or(0)).sum::<u64>();if today.saturating_add(seconds)>7200||recent.saturating_add(seconds)>1800{return false}history.push(json!([t,seconds]));item["audio_seconds"]=json!(today+seconds);item["audio_hour"]=json!(history);}
    list.push(t);
    let n=number(item,"attempts");item["attempts"]=json!(n.saturating_add(1));save(&s)
}
pub fn record(p:Provider,elapsed:Duration,ok:bool,code:u16){
    let t=now();let mut s=state().lock().unwrap_or_else(|e|e.into_inner());reset(&mut s,t);
    let item=&mut s["providers"][p.name()];if !item.is_object(){*item=json!({});}
    let k=if ok{"success"}else{"errors"};let n=number(item,k);item[k]=json!(n.saturating_add(1));
    let ms=number(item,"ms");item["ms"]=json!(ms.saturating_add(elapsed.as_millis() as u64));
    if !ok && p!=Provider::Local {item["pause_until"]=json!(t+match code{429=>60,401|403|402=>300,_=>10});}
    save(&s);
}
pub fn summary()->String{
    let mut s=state().lock().unwrap_or_else(|e|e.into_inner());reset(&mut s,now());
    [Provider::Local,Provider::Gemini,Provider::OpenRouter,Provider::Groq,Provider::Cloudflare].iter().map(|p|{
        let i=&s["providers"][p.name()];let n=number(i,"attempts");let cap=if *p==Provider::Local{"∞".into()}else{p.cap().to_string()};
        format!("{}: {n}/{cap} · OK {} · errors {} · {} ms{}",p.name(),number(i,"success"),number(i,"errors"),number(i,"ms")/n.max(1),if *p==Provider::Groq{format!(" · {} / 7200 s",number(i,"audio_seconds"))}else{String::new()})
    }).collect::<Vec<_>>().join("\n")
}
#[derive(Clone)]
pub struct TextRoute {pub offline:bool,pub cloud_first:bool,pub local_ai:bool,pub gemini_key:String,pub gemini_model:String,pub openrouter_key:String}
impl TextRoute {
    pub fn from_config(c:&Config)->Self{Self{offline:c.offline,cloud_first:c.cloud_first,local_ai:c.local_ai,gemini_key:if c.gemini_enabled{c.gemini_api_key.clone()}else{String::new()},gemini_model:c.gemini_model.clone(),openrouter_key:if c.openrouter_enabled{c.openrouter_key.clone()}else{String::new()}}}
    pub fn available(&self)->bool{(self.local_ai&&crate::local_ai::ready())||(!self.offline&&(!self.gemini_key.is_empty()||!self.openrouter_key.is_empty()))}
    fn order(&self)->Vec<Provider>{if self.offline{vec![Provider::Local]}else if self.cloud_first{vec![Provider::Gemini,Provider::OpenRouter,Provider::Local]}else{vec![Provider::Local,Provider::Gemini,Provider::OpenRouter]}}
}
pub fn voice_order(offline:bool,cloud_first:bool)->Vec<Provider>{
    if offline{vec![Provider::Local]}else if cloud_first{vec![Provider::Groq,Provider::Gemini,Provider::Cloudflare,Provider::Local]}else{vec![Provider::Local,Provider::Groq,Provider::Gemini,Provider::Cloudflare]}
}
fn cloud(agent:&ureq::Agent,p:Provider,c:&TextRoute,system:&str,prompt:&str,tokens:usize)->Result<String,u16>{
    let response=if p==Provider::OpenRouter{
        agent.post("https://openrouter.ai/api/v1/chat/completions").set("Authorization",&format!("Bearer {}",c.openrouter_key.trim()))
        .send_json(json!({"model":"openrouter/free","messages":[{"role":"system","content":system},{"role":"user","content":prompt}],"max_tokens":tokens,"temperature":0.1,"provider":{"data_collection":"deny","zdr":true}}))
    }else{
        if !c.gemini_model.bytes().all(|b|b.is_ascii_alphanumeric()||b"._-".contains(&b)){return Err(400)}
        agent.post(&format!("https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent",c.gemini_model)).set("x-goog-api-key",c.gemini_key.trim())
        .send_json(json!({"systemInstruction":{"parts":[{"text":system}]},"contents":[{"parts":[{"text":prompt}]}],"generationConfig":{"temperature":0.1,"maxOutputTokens":tokens}}))
    };
    let val:Value=response.map_err(|e|match e{ureq::Error::Status(n,_)=>n,_=>0})?.into_json().map_err(|_|0u16)?;
    let text=if p==Provider::OpenRouter{val.pointer("/choices/0/message/content")}else{val.pointer("/candidates/0/content/parts/0/text")};
    text.and_then(Value::as_str).map(str::trim).filter(|s|!s.is_empty()).map(str::to_owned).ok_or(0)
}
pub fn text(c:&TextRoute,system:&str,prompt:&str,tokens:usize,valid:&impl Fn()->bool,accept:&impl Fn(&str)->bool)->Option<(String,Provider)>{
    let agent=ureq::AgentBuilder::new().redirects(0).timeout(Duration::from_secs(5)).build();
    for p in c.order(){
        if !valid(){return None}
        let enabled=match p{Provider::Local=>c.local_ai&&crate::local_ai::ready()&&prompt.len()<=2000,Provider::Gemini=>!c.gemini_key.trim().is_empty(),Provider::OpenRouter=>!c.openrouter_key.trim().is_empty(),_=>false};
        if !enabled||!reserve(p){continue}
        let start=Instant::now();
        let result=if p==Provider::Local{crate::local_ai::complete(system,prompt,tokens,valid).map_err(|_|0u16)}else{cloud(&agent,p,c,system,prompt,tokens)};
        match result{Ok(s) if valid()&&accept(&s)=>{record(p,start.elapsed(),true,200);return Some((s,p))},Ok(_)=>record(p,start.elapsed(),false,200),Err(code)=>record(p,start.elapsed(),false,code)}
    }None
}
#[test] fn route_policy(){assert_eq!(voice_order(true,true),vec![Provider::Local]);assert_eq!(voice_order(false,false)[0],Provider::Local);assert_eq!(voice_order(false,true)[0],Provider::Groq);assert_eq!(Provider::OpenRouter.cap(),50);}
