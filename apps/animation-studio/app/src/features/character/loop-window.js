// Source-local loop window; end is exclusive so the repeated pose is never duplicated.
// All outputs retain the existing 8/12/16 FPS and maximum 64 sprite-cell contract.
export const preservesClimbReady = name => /^climb_up(?:_left|_right)?$/.test(name);
export function loopFrameLimit(name) { return preservesClimbReady(name) ? 63 : 64; }
export function normalizeLoopWindow(raw, sourceDuration, fps, name) {
  if (!raw || typeof raw !== "object" || !Number.isFinite(+raw.start) || !Number.isFinite(+raw.end)) return null;
  const start=+raw.start,end=+raw.end,limit=+sourceDuration,rate=+fps;
  if(![8,12,16].includes(rate)||!Number.isFinite(limit)||start<0||end>limit+1e-4||end<=start) return null;
  const count=Math.round((end-start)*rate);
  if(count<2||count>loopFrameLimit(name))return null;
  return {start,end:Math.min(limit,end),mode:raw.mode==="auto"?"auto":"manual",
    ...(Number.isFinite(raw.seamRatio)?{seamRatio:Math.max(0,raw.seamRatio)}:{}),
    ...(Number.isFinite(raw.improvement)?{improvement:Math.max(0,Math.min(100,raw.improvement))}:{})};
}
export function loopSampleTime(index,count,window,reverse=false) {
  const n=Math.max(1,Math.round(+count||1)), i=Math.max(0,Math.min(n-1,Math.round(+index||0)));
  return window.start + (reverse?n-1-i:i)/n*(window.end-window.start);
}
export function sheetFrames(clip) {return clip.readyFrame?[...clip.frames,clip.readyFrame]:clip.frames;}
export function climbReadyFrameIndex(clip) {return clip?.readyFrame?clip.frames.length:0;}
export function sameVideoFile(a,b) {return !!a&&!!b&&(a===b||(a.name===b.name&&a.size===b.size&&a.lastModified===b.lastModified));}
export function editLoopClip(clip,window,fps=clip.targetFps) {
  const rate=+fps;
  const selected=window?normalizeLoopWindow(window,clip.sourceDuration,rate,clip.name):null;
  if(window&&!selected)throw new Error("Loop range is outside the source or exceeds the sprite frame limit.");
  const duration=selected?selected.end-selected.start:Math.max(.01,Math.min(clip.sourceDuration||clip.duration,clip.fullDuration||clip.duration));
  return {...clip,loopWindow:selected,loopBatchMode:selected?null:"manual-full",loopBatchWarning:"",fullDuration:selected?(clip.fullDuration||clip.duration):null,duration,targetFps:rate,
    targetFrames:Math.max(1,Math.round(duration*rate)),frames:[],readyFrame:null,sheet:null,status:clip.sourceFile?"imported":"missing",
    warning:Math.round(duration*rate)>64?"Source profile exceeds 64 frames; reduce duration or FPS.":"",cleanupDirty:false};
}
// Runtime transition clips must retain their authored range, even when a
// legacy playback profile marks them as looping (e.g. jump/fall).
const BATCH_TRANSITIONS = new Set(["appear","disappear","wake","sit","land","jump","fall","climb_top","drag_release"]);
export function batchLoopGroups(clips,names) {
  const available=new Set(names), visited=new Set(),groups=[];
  const eligible=c=>c?.sourceFile&&c.loop===true&&!BATCH_TRANSITIONS.has(c.name)&&!c.loopWindow&&c.loopBatchMode!=="manual-full";
  for(const name of names){
    if(visited.has(name))continue;
    const c=clips[name];
    const peerName=name==="climb_up"?"climb_down":name==="climb_down"?"climb_up":null;
    const peer=clips[peerName];
    if(peerName&&available.has(peerName)&&sameVideoFile(c?.sourceFile,peer?.sourceFile)&&
       (name==="climb_down"?c.reversePlayback:peer.reversePlayback)){
      visited.add(name);visited.add(peerName);
      // Never replace either side of a previously authored linked pair.
      if(eligible(c)&&eligible(peer))groups.push(["climb_up","climb_down"]);
    }else if(eligible(c))groups.push([name]);
  }
  return groups;
}
export async function detectBatchLoops(clips,names,detect,onProgress=()=>{}) {
  const next={...clips},groups=batchLoopGroups(clips,names),applied=[],review=[];
  for(const [i,group] of groups.entries()){
    const name=group[0],source=next[name];
    const progress=(percent,phase)=>onProgress((i+Math.max(0,Math.min(100,percent))/100)/groups.length*100,name,phase);
    progress(0,"Detecting seamless loop");
    let warning="";
    try{
      const result=await detect(source,progress);
      if(!result)warning="No reliable seamless loop detected. Original timing kept; review the preview or choose a manual range.";
      else{
        // Stage the entire reverse pair before committing either member.
        const replacements=group.map(n=>[n,editLoopClip(next[n],result,source.targetFps)]);
        for(const [n,c] of replacements){next[n]=c;applied.push(n);}
      }
    }catch(error){warning="Auto loop detection could not finish. Original timing kept: "+(error?.message||String(error));}
    if(warning)for(const n of group){next[n]={...next[n],loopBatchWarning:warning};review.push(n);}
    progress(100,warning?"Loop review needed":"Loop candidate detected");
  }
  return {clips:next,applied,review};
}
const diff=(a,b)=>{let sum=0;for(let k=0;k<a.length;k++)sum+=Math.abs(a[k]-b[k]);return sum/a.length;};
function velocityDiff(a,b,c,d){let sum=0;for(let k=0;k<a.length;k++)sum+=Math.abs((b[k]-a[k])-(d[k]-c[k]));return sum/a.length;}
const median=values=>{const a=[...values].sort((x,y)=>x-y);return a[Math.floor(a.length/2)]||0;};
// Compare same pose AND motion direction at a possible seam. Score the actual
// target-FPS last-to-first step relative to ordinary intra-cycle frame steps.
export function findSeamlessLoop(frames,times,sourceDuration,fps,name) {
  if(!Array.isArray(frames)||frames.length<12||frames.length!==times.length||!frames[0]?.length)return null;
  const n=frames.length, step=(times[n-1]-times[0])/(n-1);
  if(!Number.isFinite(step)||step<=0)return null;
  const cache=new Float64Array(n*n);cache.fill(-1);
  const distance=(i,j)=>{const k=i*n+j;if(cache[k]>=0)return cache[k];const v=diff(frames[i],frames[j]);cache[k]=cache[j*n+i]=v;return v;};
  const ds=frames.slice(1).map((v,i)=>distance(i,i+1)), globalMotion=median(ds);
  const candidates=[];
  const range=(i,j)=>{const count=Math.round((times[j]-times[i])*fps);
    if(count<6||count>loopFrameLimit(name))return null;
    const ids=Array.from({length:count},(_,k)=>Math.min(j-1,Math.round(i+k*(j-i)/count)));
    const deltas=ids.slice(1).map((id,k)=>distance(ids[k],id));
    const typical=median(deltas), seam=distance(ids.at(-1),i);
    return {count,seam,typical,ratio:seam/Math.max(typical,.001),ids};
  };
  const baseline=range(0,n-1);
  if(globalMotion<.0015&&baseline&&baseline.seam<.004)
    return {start:0,end:Math.min(sourceDuration,times[n-1]+step,loopFrameLimit(name)/fps),mode:"auto",seamRatio:baseline.ratio,improvement:0};
  if(globalMotion<.0015)return null;
  const minSpan=Math.max(8,Math.ceil(.65/step)),maxSpan=Math.min(n-3,Math.floor(loopFrameLimit(name)/fps/step),Math.ceil(3.5/step));
  for(let i=2;i<n-minSpan-2;i++){
    for(let j=i+minSpan;j<Math.min(n-2,i+maxSpan+1);j++){
      const pose=(distance(i-2,j-2)+distance(i-1,j-1)+distance(i,j)+distance(i+1,j+1)+distance(i+2,j+2))/5;
      if(pose>globalMotion*3.3+.003)continue;
      const vel=velocityDiff(frames[i-1],frames[i+1],frames[j-1],frames[j+1]);
      // Cheap bound avoids evaluating obviously different poses.
      if(vel>globalMotion*4.5+.004)continue;
      const m=range(i,j);if(!m||m.typical<.002||m.ratio>1.35||pose>m.typical*1.45+.002)continue;
      const lead=ds.slice(i,i+Math.max(2,Math.round(.22/step)));
      const mean=lead.reduce((a,b)=>a+b,0)/lead.length;
      const score=pose+.5*vel+.18*Math.max(0,m.seam-m.typical)+.18*Math.abs(mean-globalMotion)+.006*Math.max(0,m.ratio-.8);
      candidates.push({i,j,m,score});
    }
  }
  candidates.sort((a,b)=>a.score-b.score);
  const best=candidates[0];
  if(!best)return null;
  const start=times[best.i],end=times[best.j];
  return {start,end,mode:"auto",seamRatio:best.m.ratio,improvement:baseline?.seam>0?100*(1-best.m.seam/baseline.seam):0};
}
