// Frame order is applied before composing sprites; neither the original video
// nor the Runtime's animation or physics contract is changed.
export function frameSampleTime(index, count, duration, reverse = false) {
  const frames = Math.max(1, Math.round(Number(count) || 1));
  const last = Math.max(0, Number(duration) - 0.001);
  const safeIndex = Math.max(0, Math.min(frames - 1, Math.round(Number(index) || 0)));
  if (frames === 1) return 0;
  const sourceIndex = reverse === true ? frames - 1 - safeIndex : safeIndex;
  return sourceIndex / (frames - 1) * last;
}

// An isolated full-character first frame followed by two effectively empty
// frames is an authoring flash, not part of an appearance. Replace only
// that sample with the next one, preserving the clip duration and SFX sync.
export function suppressAppearLead(name, scores) {
  if(name!=="appear" || !Array.isArray(scores) || scores.length!==4 || !scores.every(Number.isFinite))return false;
  const [first,second,third,last]=scores;
  return first>=.055 && last>=.055 && first>=last*.55 && first<=last*1.8
    && second<=first*.12 && third<=first*.12;
}

// Detach only the selected animation's in-memory video and derived images.
export function detachClipVideo(clip) {
  const audio = clip.audio ?? {};
  return {
    ...clip, sourceFile: null, sourceUrl: "", reversePlayback: false, loopWindow:null, loopBatchMode:null, loopBatchWarning:"", fullDuration:null, readyFrame:null,
    sourceDuration: 0, sourceWidth: 0, sourceHeight: 0,
    frames: [], sheet: null, sourcePlacement: null, sourceKeyColor: null,
    sourceBounds: null, subjectFit: null, standardizationMetrics: null,
    clean: { ...clip.clean, keyColorMode: "auto", keyColor: null },
    audio: audio.mode === "source"
      ? { ...audio, mode: "none", origin: "recommended", reviewed: false }
      : { ...audio },
    status: "missing", warning: ""
  };
}

// Reuse the File, not its object URL or mutable processed output. The caller
// supplies an independent object URL so either clip can subsequently change.
export function reuseClimbUpSource(source, target, sourceUrl) {
  if (!source?.sourceFile || !target || !sourceUrl) {
    throw new Error("Import Climb Up before reusing it for Climb Down.");
  }
  const audio = target.audio ?? {};
  return {
    ...target,
    sourceFile: source.sourceFile,
    sourceUrl,
    sourceDuration: source.sourceDuration,
    sourceWidth: source.sourceWidth,
    sourceHeight: source.sourceHeight,
    duration: source.duration,
    loopWindow:source.loopWindow?{...source.loopWindow}:null,loopBatchMode:source.loopBatchMode??null,loopBatchWarning:source.loopBatchWarning??"",fullDuration:source.fullDuration??null,readyFrame:null,
    targetFps: source.targetFps,
    targetFrames: source.targetFrames,
    loop: true,
    reversePlayback: true,
    clean: { ...source.clean },
    audio: audio.mode === "external" && audio.externalFile
      ? { ...audio }
      : { ...audio, mode: "none", externalFile: null, externalUrl: "", reviewed: true },
    frames: [],
    sheet: null,
    sourcePlacement: null,
    sourceKeyColor: null,
    sourceBounds: null,
    subjectFit: null,
    standardizationMetrics: null,
    status: "imported",
    warning: ""
  };
}
