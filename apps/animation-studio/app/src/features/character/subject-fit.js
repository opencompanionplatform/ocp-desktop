export const SUBJECT_FIT_DEFAULTS = Object.freeze({
  targetWidthRatio: 0.88,
  targetHeightRatio: 0.92,
  paddingXRatio: 0.06,
  paddingTopRatio: 0.04,
  paddingBottomRatio: 0.025,
  maxUpscale: 2.5,
});

export const CHARACTER_STANDARDIZATION_DEFAULTS = Object.freeze({
  enabled: true,
  referenceAnimation: "idle",
  baselineRatio: 0.985,
  centerXRatio: 0.5,
  standingHeightTolerance: 0.035,
  minScaleCorrection: 0.78,
  maxScaleCorrection: 1.28,
  overflowAllowanceRatio: 0.04,
});

const STANDING_ANIMATIONS = new Set([
  "idle", "angry", "happy", "sad", "surprised", "speak", "think", "wake",
  "walk_left", "walk_right", "wave",
]);
const GROUND_ANIMATIONS = new Set(["sit", "sleep", "land"]);
const WALL_ANIMATIONS = new Set([
  "climb_up", "climb_down", "climb_top", "hang",
  "climb_up_left", "climb_up_right", "climb_down_left", "climb_down_right",
  "hang_left", "hang_right",
]);
const AIR_ANIMATIONS = new Set(["jump", "fall", "appear", "disappear"]);
const FX_CHARACTER_CORE_ANIMATIONS = new Set(["appear", "disappear"]);
const DISAPPEAR_MEASUREMENT_DEFAULTS = Object.freeze({
  startRatio: 0.10,
  endRatio: 0.40,
  minCoreAreaRatio: 0.70,
});
const CHARACTER_MEASUREMENT_OPTIONS_DEFAULTS = Object.freeze({
  minCoreAreaRatio: 0,
  sourceHeight: 0,
  sourceWidth: 0,
  referenceHeightRatio: 0,
  referenceWidthRatio: 0,
  lockedFxReference: false,
});

export function poseGroupForAnimation(animationName) {
  if (GROUND_ANIMATIONS.has(animationName)) return "ground";
  if (WALL_ANIMATIONS.has(animationName)) return "wall";
  if (AIR_ANIMATIONS.has(animationName)) return "air";
  if (STANDING_ANIMATIONS.has(animationName)) return "standing";
  return "standing";
}

function finitePositive(value, fallback) {
  const number = Number(value);
  return Number.isFinite(number) && number > 0 ? number : fallback;
}

export function unionSubjectBounds(boundsList) {
  const valid = (boundsList ?? []).filter((bounds) => bounds
    && Number.isFinite(bounds.x)
    && Number.isFinite(bounds.y)
    && Number.isFinite(bounds.width)
    && Number.isFinite(bounds.height)
    && bounds.width > 0
    && bounds.height > 0);
  if (valid.length === 0) return null;

  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const bounds of valid) {
    minX = Math.min(minX, bounds.x);
    minY = Math.min(minY, bounds.y);
    maxX = Math.max(maxX, bounds.x + bounds.width);
    maxY = Math.max(maxY, bounds.y + bounds.height);
  }
  return {
    x: minX,
    y: minY,
    width: Math.max(1, maxX - minX),
    height: Math.max(1, maxY - minY),
  };
}


export function usesCharacterCoreMeasurement(animationName) {
  return FX_CHARACTER_CORE_ANIMATIONS.has(String(animationName || "").toLowerCase());
}

export function measurementWindowForAnimation(animationName) {
  const normalizedName = String(animationName || "").toLowerCase();
  if (normalizedName === "disappear") {
    return {
      startRatio: DISAPPEAR_MEASUREMENT_DEFAULTS.startRatio,
      endRatio: DISAPPEAR_MEASUREMENT_DEFAULTS.endRatio,
    };
  }
  return { startRatio: 0, endRatio: 1 };
}

export function measureCharacterCoreAlphaBounds(imageData, {
  alphaThreshold = 48,
  rowMassRatio = 0.055,
  colMassRatio = 0.07,
  paddingRatio = 0.07,
  brightNeutralLuma = 210,
  brightNeutralSaturation = 0.24,
} = {}) {
  const pixels = imageData?.data;
  const width = Math.max(0, Math.round(Number(imageData?.width) || 0));
  const height = Math.max(0, Math.round(Number(imageData?.height) || 0));
  if (!pixels || width <= 0 || height <= 0 || pixels.length < width * height * 4) return null;

  const safeAlphaThreshold = Math.max(0, Math.min(254, Number(alphaThreshold) || 48));
  const safeRowMassRatio = Math.max(0.01, Math.min(0.5, Number(rowMassRatio) || 0.055));
  const safeColMassRatio = Math.max(0.01, Math.min(0.5, Number(colMassRatio) || 0.07));
  const safePaddingRatio = Math.max(0, Math.min(0.25, Number(paddingRatio) || 0.07));
  const safeBrightNeutralLuma = Math.max(0, Math.min(255, Number(brightNeutralLuma) || 210));
  const safeBrightNeutralSaturation = Math.max(0, Math.min(1, Number(brightNeutralSaturation) || 0.24));

  const rowMass = new Float64Array(height);
  const colMass = new Float64Array(width);
  let peakRow = 0;
  let peakCol = 0;

  for (let y = 0; y < height; y += 1) {
    for (let x = 0; x < width; x += 1) {
      const index = (y * width + x) * 4;
      const alpha = pixels[index + 3];
      if (alpha <= safeAlphaThreshold) continue;

      const red = pixels[index];
      const green = pixels[index + 1];
      const blue = pixels[index + 2];
      const channelMax = Math.max(red, green, blue);
      const channelMin = Math.min(red, green, blue);
      const saturation = channelMax <= 0 ? 0 : (channelMax - channelMin) / channelMax;
      const luma = red * 0.2126 + green * 0.7152 + blue * 0.0722;
      const brightNeutralGlow = luma >= safeBrightNeutralLuma && saturation <= safeBrightNeutralSaturation;
      const veryBrightGlow = luma >= 232;
      const translucentLight = alpha < 220 && luma >= 150;
      const glowWeight = brightNeutralGlow ? 0.035 : (veryBrightGlow ? 0.08 : (translucentLight ? 0.18 : 1));
      const opacity = alpha / 255;
      const weight = alpha * opacity * glowWeight;

      rowMass[y] += weight;
      colMass[x] += weight;
    }
    peakRow = Math.max(peakRow, rowMass[y]);
  }
  for (let x = 0; x < width; x += 1) peakCol = Math.max(peakCol, colMass[x]);
  if (peakRow <= 0 || peakCol <= 0) return null;

  const significantSpan = (masses, peak, ratio) => {
    const threshold = peak * ratio;
    let first = -1;
    let last = -1;
    for (let index = 0; index < masses.length; index += 1) {
      if (masses[index] < threshold) continue;
      if (first < 0) first = index;
      last = index;
    }
    return first < 0 ? null : { start: first, end: last + 1 };
  };

  const xSpan = significantSpan(colMass, peakCol, safeColMassRatio);
  const ySpan = significantSpan(rowMass, peakRow, safeRowMassRatio);
  if (!xSpan || !ySpan) return null;

  const padX = Math.max(1, Math.round((xSpan.end - xSpan.start) * safePaddingRatio));
  const padY = Math.max(1, Math.round((ySpan.end - ySpan.start) * safePaddingRatio));
  const left = Math.max(0, xSpan.start - padX);
  const top = Math.max(0, ySpan.start - padY);
  const right = Math.min(width, xSpan.end + padX);
  const bottom = Math.min(height, ySpan.end + padY);

  return {
    x: left,
    y: top,
    width: Math.max(1, right - left),
    height: Math.max(1, bottom - top),
  };
}

/**
 * @param {Array<object | null | undefined>} boundsList
 * @param {string} animationName
 * @param {{ minCoreAreaRatio?: number, sourceHeight?: number, sourceWidth?: number, referenceHeightRatio?: number, referenceWidthRatio?: number, lockedFxReference?: boolean }} [options]
 */
export function selectCharacterMeasurementBounds(
  boundsList,
  animationName,
  options = CHARACTER_MEASUREMENT_OPTIONS_DEFAULTS,
) {
  const samples = boundsList ?? [];
  const valid = samples
    .map((bounds, sampleIndex) => ({ bounds, sampleIndex }))
    .filter(({ bounds }) => bounds
      && Number.isFinite(bounds.x)
      && Number.isFinite(bounds.y)
      && Number.isFinite(bounds.width)
      && Number.isFinite(bounds.height)
      && bounds.width > 0
      && bounds.height > 0);
  if (valid.length === 0) return null;
  if (!usesCharacterCoreMeasurement(animationName)) return unionSubjectBounds(valid.map(({ bounds }) => bounds));

  // In a locked reference workflow, use a representative intact body near
  // the user's Idle reference. Large glow-only frames may fill the source,
  // and must not be treated as a larger character. If no plausible body
  // exists we retain the conservative legacy measurement (no fail-open).
  const refW=finitePositive(options.referenceWidthRatio,0);
  const refH=finitePositive(options.referenceHeightRatio,0);
  const srcW=finitePositive(options.sourceWidth,0);
  const srcH=finitePositive(options.sourceHeight,0);
  if(options.lockedFxReference && refW>0 && refH>0 && srcW>0 && srcH>0){
    const candidates=valid.map(({bounds,sampleIndex})=>{
      const w=bounds.width/(srcW*refW),h=bounds.height/(srcH*refH);
      return {bounds,sampleIndex,w,h,score:Math.abs(Math.log(w))+Math.abs(Math.log(h))};
    }).filter(({w,h})=>w>=.40&&w<=1.30&&h>=.45&&h<=1.30&&w*h>=.32);
    if(candidates.length){
      candidates.sort((a,b)=>a.score-b.score||a.sampleIndex-b.sampleIndex);
      const body=candidates[0].bounds;
      return {x:body.x,y:body.y,width:body.width,height:body.height};
    }
  }

  const normalizedName = String(animationName || "").toLowerCase();
  const maxArea = Math.max(...valid.map(({ bounds }) => bounds.width * bounds.height));
  const safeMinCoreAreaRatio = normalizedName === "disappear"
    ? Math.max(0, Math.min(1, Number(options.minCoreAreaRatio) || DISAPPEAR_MEASUREMENT_DEFAULTS.minCoreAreaRatio))
    : 0;
  const candidates = normalizedName === "disappear"
    ? valid.filter(({ bounds }) => bounds.width * bounds.height >= maxArea * safeMinCoreAreaRatio)
    : valid;

  const safeSourceHeight = finitePositive(options.sourceHeight, 0);
  const safeReferenceHeightRatio = finitePositive(options.referenceHeightRatio, 0);
  const hasReferenceHeight = normalizedName === "disappear"
    && safeSourceHeight > 0
    && safeReferenceHeightRatio > 0;
  const lastSampleIndex = Math.max(1, samples.length - 1);

  let best = candidates[0];
  let bestScore = -Infinity;
  for (const candidate of candidates) {
    const { bounds, sampleIndex } = candidate;
    const area = bounds.width * bounds.height;
    const areaScore = maxArea > 0 ? area / maxArea : 0;
    const aspect = bounds.height / Math.max(1, bounds.width);
    const shapeScore = Math.max(0.65, Math.min(1.35, aspect)) / 1.35;
    const earlyScore = 1 - (sampleIndex / lastSampleIndex);
    let score = areaScore * 0.78 + shapeScore * 0.12 + earlyScore * 0.10;

    if (hasReferenceHeight) {
      const currentHeightRatio = bounds.height / safeSourceHeight;
      const relativeDeviation = Math.abs(currentHeightRatio - safeReferenceHeightRatio) / safeReferenceHeightRatio;
      const referenceScore = 1 - Math.min(1, relativeDeviation);
      score = areaScore * 0.38 + referenceScore * 0.42 + earlyScore * 0.15 + shapeScore * 0.05;
    }

    if (score <= bestScore) continue;
    best = candidate;
    bestScore = score;
  }

  return {
    x: best.bounds.x,
    y: best.bounds.y,
    width: best.bounds.width,
    height: best.bounds.height,
  };
}

export function computeSubjectPlacement(bounds, frameWidth, frameHeight, options = {}) {
  if (!bounds) return null;
  const width = finitePositive(frameWidth, 512);
  const height = finitePositive(frameHeight, 512);
  const settings = { ...SUBJECT_FIT_DEFAULTS, ...options };

  const padX = bounds.width * settings.paddingXRatio;
  const padTop = bounds.height * settings.paddingTopRatio;
  const padBottom = bounds.height * settings.paddingBottomRatio;
  const cropX = Math.max(0, bounds.x - padX);
  const cropY = Math.max(0, bounds.y - padTop);
  const cropRight = Math.min(width, bounds.x + bounds.width + padX);
  const cropBottom = Math.min(height, bounds.y + bounds.height + padBottom);
  const cropWidth = Math.max(1, cropRight - cropX);
  const cropHeight = Math.max(1, cropBottom - cropY);

  const widthScale = (width * settings.targetWidthRatio) / cropWidth;
  const heightScale = (height * settings.targetHeightRatio) / cropHeight;
  const fitScale = Math.min(widthScale, heightScale);
  // Portrait sources that already fill the 512x512 authoring cell should keep
  // their current character size. Only small subjects are enlarged.
  const scale = Math.min(settings.maxUpscale, Math.max(1, fitScale));
  const drawWidth = cropWidth * scale;
  const drawHeight = cropHeight * scale;

  return {
    cropX,
    cropY,
    cropWidth,
    cropHeight,
    drawX: (width - drawWidth) / 2,
    drawY: height - drawHeight,
    drawWidth,
    drawHeight,
    scale,
    applied: scale > 1.01,
  };
}

export function computeSourceCropPlacement(bounds, sourceWidth, sourceHeight, targetWidth, targetHeight, options = {}) {
  if (!bounds) return null;
  const sourceW = finitePositive(sourceWidth, targetWidth || 512);
  const sourceH = finitePositive(sourceHeight, targetHeight || 512);
  const targetW = finitePositive(targetWidth, 512);
  const targetH = finitePositive(targetHeight, 512);
  const settings = {
    targetWidthRatio: 0.92,
    targetHeightRatio: 0.96,
    paddingXRatio: 0.02,
    paddingTopRatio: 0.012,
    paddingBottomRatio: 0.01,
    maxUpscale: 4,
    ...options,
  };

  const padX = bounds.width * settings.paddingXRatio;
  const padTop = bounds.height * settings.paddingTopRatio;
  const padBottom = bounds.height * settings.paddingBottomRatio;
  const cropX = Math.max(0, bounds.x - padX);
  const cropY = Math.max(0, bounds.y - padTop);
  const cropRight = Math.min(sourceW, bounds.x + bounds.width + padX);
  const cropBottom = Math.min(sourceH, bounds.y + bounds.height + padBottom);
  const cropWidth = Math.max(1, cropRight - cropX);
  const cropHeight = Math.max(1, cropBottom - cropY);

  const scale = Math.min(
    settings.maxUpscale,
    (targetW * settings.targetWidthRatio) / cropWidth,
    (targetH * settings.targetHeightRatio) / cropHeight,
  );
  const drawWidth = cropWidth * scale;
  const drawHeight = cropHeight * scale;

  return {
    cropX,
    cropY,
    cropWidth,
    cropHeight,
    drawX: (targetW - drawWidth) / 2,
    drawY: targetH - drawHeight,
    drawWidth,
    drawHeight,
    scale,
    sourceWidth: sourceW,
    sourceHeight: sourceH,
    applied: true,
  };
}


export function createCharacterMasterProfile(
  referenceBounds,
  sourceWidth,
  sourceHeight,
  targetWidth = 512,
  targetHeight = 512,
  options = {},
) {
  if (!referenceBounds) return null;
  const sourceW = finitePositive(sourceWidth, targetWidth);
  const sourceH = finitePositive(sourceHeight, targetHeight);
  const targetW = finitePositive(targetWidth, 512);
  const targetH = finitePositive(targetHeight, 512);
  const settings = { ...CHARACTER_STANDARDIZATION_DEFAULTS, ...options };
  const placement = computeSourceCropPlacement(referenceBounds, sourceW, sourceH, targetW, targetH, options);
  if (!placement) return null;

  return {
    version: 1,
    referenceAnimation: String(settings.referenceAnimation || "idle"),
    referenceWidthRatio: referenceBounds.width / sourceW,
    referenceHeightRatio: referenceBounds.height / sourceH,
    normalizedSourceScale: placement.scale * sourceH / targetH,
    baselineRatio: Number(settings.baselineRatio),
    centerXRatio: Number(settings.centerXRatio),
    standingHeightTolerance: Number(settings.standingHeightTolerance),
    minScaleCorrection: Number(settings.minScaleCorrection),
    maxScaleCorrection: Number(settings.maxScaleCorrection),
    overflowAllowanceRatio: Number(settings.overflowAllowanceRatio),
  };
}


export function computeStandardizedSourcePlacement(
  bounds,
  sourceWidth,
  sourceHeight,
  targetWidth,
  targetHeight,
  masterProfile,
  animationName,
  options = {},
) {
  if (!bounds || !masterProfile) return null;
  const sourceW = finitePositive(sourceWidth, targetWidth || 512);
  const sourceH = finitePositive(sourceHeight, targetHeight || 512);
  const targetW = finitePositive(targetWidth, 512);
  const targetH = finitePositive(targetHeight, 512);
  const settings = { ...CHARACTER_STANDARDIZATION_DEFAULTS, ...masterProfile, ...options };
  const normalizedName = String(animationName || "").toLowerCase();
  const poseGroup = poseGroupForAnimation(animationName);

  const lockedNormalizedSourceScale = finitePositive(options.lockedNormalizedSourceScale, 0);
  const pairScaleLocked = lockedNormalizedSourceScale > 0;
  let scale = (pairScaleLocked ? lockedNormalizedSourceScale : finitePositive(settings.normalizedSourceScale, 1)) * targetH / sourceH;
  let correction = 1;
  const currentHeightRatio = Math.max(1 / sourceH, bounds.height / sourceH);
  const referenceHeightRatio = finitePositive(settings.referenceHeightRatio, currentHeightRatio);
  const useReferenceHeightCorrection = !pairScaleLocked && (poseGroup === "standing"
    || poseGroup === "wall"
    || normalizedName === "disappear");
  if (useReferenceHeightCorrection) {
    const rawCorrection = referenceHeightRatio / currentHeightRatio;
    const tolerance = Math.max(0, Number(settings.standingHeightTolerance) || 0);
    if (Math.abs(rawCorrection - 1) > tolerance) {
      correction = Math.max(
        finitePositive(settings.minScaleCorrection, 0.78),
        Math.min(finitePositive(settings.maxScaleCorrection, 1.28), rawCorrection),
      );
      scale *= correction;
    }
  }

  const overflowAllowance = Math.max(0, Number(settings.overflowAllowanceRatio) || 0);
  const safetyWidth = targetW * (1 + overflowAllowance);
  const safetyHeight = targetH * (1 + overflowAllowance);
  const safetyScale = Math.min(
    safetyWidth / Math.max(1, bounds.width),
    safetyHeight / Math.max(1, bounds.height),
  );
  const safetyLimited = scale > safetyScale;
  scale = Math.min(scale, safetyScale);

  const sourceAnchorX = bounds.x + bounds.width / 2;
  const sourceAnchorY = bounds.y + bounds.height;
  const targetAnchorX = targetW * Number(settings.centerXRatio || 0.5);
  const targetAnchorY = targetH * Number(settings.baselineRatio || 0.985);
  const drawWidth = sourceW * scale;
  const drawHeight = sourceH * scale;

  return {
    cropX: 0,
    cropY: 0,
    cropWidth: sourceW,
    cropHeight: sourceH,
    drawX: targetAnchorX - sourceAnchorX * scale,
    drawY: targetAnchorY - sourceAnchorY * scale,
    drawWidth,
    drawHeight,
    scale,
    sourceWidth: sourceW,
    sourceHeight: sourceH,
    applied: true,
    standardized: true,
    poseGroup,
    correction,
    pairScaleLocked,
    safetyLimited,
    referenceAnimation: settings.referenceAnimation || "idle",
  };
}


// A locked rectangle is calibration, not a per-clip crop. Coordinates are
// saved relative to the full source video so equivalent-resolution clips share
// exactly the same transform. A different aspect ratio requires Auto Fit.
export function normalizeLockedReference(value) {
  if (!value || typeof value !== "object") return null;
  const { x, y, width, height, aspect } = value;
  if (![x,y,width,height,aspect].every(Number.isFinite) || aspect <= 0
    || aspect < 0.1 || aspect > 10 || x < 0 || y < 0 || width < 0.02 || height < 0.02
    || x + width > 1.000001 || y + height > 1.000001) return null;
  const result={x,y,width:Math.min(width,1-x),height:Math.min(height,1-y),aspect,
    ...(value.fitMode==="auto-standard"?{fitMode:"auto-standard"}:{})};
  // Persist the measured source-space body and pose envelopes separately from
  // the shared scale rectangle. They are guides, never additional scale fits.
  const poses={};
  if(value.poseReferences&&typeof value.poseReferences==="object"){
    for(const [name,pose] of Object.entries(value.poseReferences).slice(0,64)){
      if(!/^[a-z][a-z0-9_]{0,63}$/.test(name)||!pose)continue;
      const valid=normalizeLockedReference({x:pose.x,y:pose.y,width:pose.width,height:pose.height,aspect:pose.aspect});
      if(valid&&Math.abs(valid.aspect/aspect-1)<=.005)poses[name]=valid;
    }
  }
  if(Object.keys(poses).length)result.poseReferences=poses;
  return result;
}

export function lockedReferenceFromPoints(start,end,aspect) {
  if (!start || !end) return null;
  const clamp=(v)=>Math.max(0,Math.min(1,v));
  const ax=clamp(start.x), ay=clamp(start.y), bx=clamp(end.x), by=clamp(end.y);
  return normalizeLockedReference({x:Math.min(ax,bx),y:Math.min(ay,by),width:Math.abs(ax-bx),height:Math.abs(ay-by),aspect});
}

export function translateLockedReference(reference,deltaX,deltaY) {
  const ref=normalizeLockedReference(reference);
  if(!ref || !Number.isFinite(deltaX) || !Number.isFinite(deltaY)) return null;
  return {...ref,x:Math.max(0,Math.min(1-ref.width,ref.x+deltaX)),y:Math.max(0,Math.min(1-ref.height,ref.y+deltaY))};
}

// Calibration is shared by every clip; transient FX must not determine body scale.
export function autoStandardLockedReference(samples, padding = 0.01) {
  const idle = samples?.find(s => s.name === "idle");
  if (!idle?.bounds || !(idle.sourceWidth > 0 && idle.sourceHeight > 0)) return null;
  const aspect = idle.sourceWidth / idle.sourceHeight;
  const normalized = [];
  for (const s of samples) {
    if (usesCharacterCoreMeasurement(s.name)) continue;
    const { bounds: b, sourceWidth: w, sourceHeight: h } = s;
    if (!(w > 0 && h > 0) || Math.abs(w / h / aspect - 1) > .005 ||
      !b || ![b.x,b.y,b.width,b.height].every(Number.isFinite) || b.width <= 0 || b.height <= 0 ||
      b.x < 0 || b.y < 0 || b.x+b.width > w+1 || b.y+b.height > h+1) return null;
    normalized.push({ name:s.name, left:b.x/w, top:b.y/h, right:Math.min(1,(b.x+b.width)/w), bottom:Math.min(1,(b.y+b.height)/h) });
  }
  const anchor = normalized.find(s=>s.name==="idle");
  if (!anchor || !normalized.length) return null;
  const pad = Math.max(0,Math.min(.05,Number(padding)||0));
  const left = Math.max(0,Math.min(...normalized.map(s=>s.left))-pad);
  const right = Math.min(1,Math.max(...normalized.map(s=>s.right))+pad);
  const top = Math.max(0,Math.min(...normalized.map(s=>s.top))-pad);
  const bottom = Math.min(1,Math.max(...normalized.map(s=>s.bottom))+pad);
  // Center the union once, not the individual poses. Centering exclusively on
  // Idle's asymmetric tail wastes canvas width and shrinks every animation.
  // The 1% source padding and 6% output headroom keep the measured poses safe.
  const poseReferences=Object.fromEntries(normalized.map(p=>[p.name,{
    x:p.left,y:p.top,width:p.right-p.left,height:p.bottom-p.top,aspect,
  }]));
  // Give the intact Idle body a small safety margin without enlarging it to
  // the whole motion envelope. FX beyond this core can use the free margins.
  const idleCore=poseReferences.idle;
  const coreLeft=Math.max(0,idleCore.x-pad),coreTop=Math.max(0,idleCore.y-pad);
  poseReferences.idle={x:coreLeft,y:coreTop,width:Math.min(1,idleCore.x+idleCore.width+pad)-coreLeft,
    height:Math.min(1,idleCore.y+idleCore.height+pad)-coreTop,aspect};
  return normalizeLockedReference({x:left,y:top,width:right-left,height:bottom-top,aspect,fitMode:"auto-standard",poseReferences});
}

// Drag any edge/corner while keeping its opposite edge fixed.
export function resizeLockedReference(reference, handle, deltaX, deltaY) {
  const r=normalizeLockedReference(reference);
  if (!r || !/^(n|s|e|w|ne|nw|se|sw)$/.test(handle) ||
    !Number.isFinite(deltaX) || !Number.isFinite(deltaY)) return null;
  let l=r.x,t=r.y,rr=r.x+r.width,b=r.y+r.height;
  const min=.021; // keep slightly above the normalization minimum, even with float rounding
  if(handle.includes("w")) l=Math.max(0,Math.min(rr-min,l+deltaX));
  if(handle.includes("e")) rr=Math.min(1,Math.max(l+min,rr+deltaX));
  if(handle.includes("n")) t=Math.max(0,Math.min(b-min,t+deltaY));
  if(handle.includes("s")) b=Math.min(1,Math.max(t+min,b+deltaY));
  return normalizeLockedReference({...r,x:l,y:t,width:rr-l,height:b-t});
}

// Appear/Disappear FX fit: keep the protected character rectangle's exact affine
// transform and compress the outer video margins into remaining canvas space.
// This never invents pixels beyond the original video, and leaves normal clips unchanged.
export function computeLockedFxDrawRegions(placement, targetWidth=512, targetHeight=512) {
  const p=placement, r=p?.fxCoreRect??p?.referenceRect;
  if(!p?.lockedReference || !r || !(p.scale>0)) return null;
  function axis(size,start,length,offset,target) {
    const coreStart=offset+start*p.scale, coreEnd=offset+(start+length)*p.scale;
    if(coreStart<0 || coreEnd>target || coreEnd<=coreStart) return null;
    const outerStart=Math.max(0,offset), outerEnd=Math.min(target,offset+size*p.scale);
    // Reserve a subtle transparent perimeter where the source would otherwise clip.
    const destStart=start>0?Math.min(coreStart>2?coreStart-1:coreStart/2,Math.max(2,outerStart)):coreStart;
    const destEnd=start+length<size?Math.max(coreEnd<target-2?coreEnd+1:(target+coreEnd)/2,Math.min(target-2,outerEnd)):coreEnd;
    if((start>0&&destStart>=coreStart)||(start+length<size&&destEnd<=coreEnd)) return null;
    return { coreStart,coreEnd,segments:[[0,start,destStart,coreStart],[start,start+length,coreStart,coreEnd],[start+length,size,coreEnd,destEnd]].filter(s=>s[1]-s[0]>1e-7&&s[3]-s[2]>1e-7) };
  }
  const x=axis(p.sourceWidth,r.x,r.width,p.drawX,targetWidth);
  const y=axis(p.sourceHeight,r.y,r.height,p.drawY,targetHeight);
  if(!x||!y)return null;
  const regions=[];
  for(const xs of x.segments) for(const ys of y.segments) regions.push({
    sx:xs[0],sy:ys[0],sw:xs[1]-xs[0],sh:ys[1]-ys[0],
    dx:xs[2],dy:ys[2],dw:xs[3]-xs[2],dh:ys[3]-ys[2],
  });
  return {regions,core:{left:x.coreStart,top:y.coreStart,right:x.coreEnd,bottom:y.coreEnd}};
}

export function computeLockedReferencePlacement(reference,sourceWidth,sourceHeight,targetWidth=512,targetHeight=512,options={}) {
  const ref=normalizeLockedReference(reference);
  const sw=Number(sourceWidth), sh=Number(sourceHeight), tw=Number(targetWidth), th=Number(targetHeight);
  if (!ref || ![sw,sh,tw,th].every(n=>Number.isFinite(n)&&n>0)) return null;
  if (Math.abs(sw/sh/ref.aspect-1)>0.005) return null;
  const auto=ref.fitMode==="auto-standard";
  const baseScale=finitePositive(options.baseScale,Math.min(tw*(auto?.94:.88)/(ref.width*sw),th*(auto?.94:.86)/(ref.height*sh),4*th/sh));
  const multiplier=Math.max(.5,Math.min(2.5,Number(options.scaleMultiplier)||1));
  const scale=Math.min(baseScale*multiplier,4*th/sh);
  const ox=Math.max(-128,Math.min(128,Number(options.offsetX)||0));
  const oy=Math.max(-128,Math.min(128,Number(options.offsetY)||0));
  const guide=options.anchorReference??ref;
  const margin=6;
  const drawX=options.anchor==="left"?margin-guide.x*sw*scale+ox
    :options.anchor==="right"?tw-margin-(guide.x+guide.width)*sw*scale+ox
    :tw*.5-(ref.x+ref.width/2)*sw*scale+ox;
  const drawY=options.anchor==="top"?margin-guide.y*sh*scale+oy
    :th*.985-(ref.y+ref.height)*sh*scale+oy;
  const bounds=options.subjectBounds;
  const lockedOverflow=Boolean(bounds && (
    drawX+bounds.x*scale < -4 || drawY+bounds.y*scale < -4
    || drawX+(bounds.x+bounds.width)*scale > tw+4
    || drawY+(bounds.y+bounds.height)*scale > th+4));
  return { cropX:0,cropY:0,cropWidth:sw,cropHeight:sh,drawX,drawY,drawWidth:sw*scale,drawHeight:sh*scale,
    scale,sourceWidth:sw,sourceHeight:sh,applied:true,standardized:true,lockedReference:true,
    referenceRect:{x:ref.x*sw,y:ref.y*sh,width:ref.width*sw,height:ref.height*sh},
    lockedOverflow,referenceAnimation:"idle",correction:1,pairScaleLocked:false,safetyLimited:false };
}

// A local override is a separate source-space reference and explicit multiplier.
// Master calibration remains unchanged; no inherited Auto Fit scale can leak into locked clips.
export function resolveLockedAnimationReference(masterReference, clean = {}) {
  const master=normalizeLockedReference(masterReference);
  if(!master)return null;
  if(clean.anchorOverride==null)return master;
  const local=normalizeLockedReference(clean.anchorOverride);
  if(!local)return null;
  return normalizeLockedReference({...local,fitMode:master.fitMode});
}
export function autoAnchorForAnimation(name) {
  if(/^hang(?:_left|_right)?$/.test(name))return "top";
  if(/^climb_(?:up|down)_left$/.test(name))return "left";
  if(/^climb_(?:up|down)_right$/.test(name))return "right";
  return "shared";
}

export function computeLockedAnimationPlacement(masterReference, sourceWidth, sourceHeight, targetWidth=512, targetHeight=512, clean={}, subjectBounds=null, animationName="") {
  const master=normalizeLockedReference(masterReference);
  const reference=resolveLockedAnimationReference(master,clean);
  if(!reference)return null;
  const hasOverride=clean.anchorOverride!=null;
  // Resizing a local border changes its anchor, NOT the character's scale.
  // Scale remains an explicit multiplier of the master calibration.
  const masterPlacement=computeLockedReferencePlacement(master,sourceHeight*master.aspect,sourceHeight,targetWidth,targetHeight);
  if(!masterPlacement)return null;
  const sameAspect=Math.abs(sourceWidth/sourceHeight/master.aspect-1)<=.005;
  const measuredGuide=sameAspect?master.poseReferences?.[animationName]:null;
  const anchor=autoAnchorForAnimation(animationName);
  const guide=hasOverride?reference:measuredGuide;
  // A previously saved master without measured pose metadata retains its
  // original alignment until recalibrated or an explicit local border is set.
  const result=computeLockedReferencePlacement(reference,sourceWidth,sourceHeight,targetWidth,targetHeight,{
    offsetX:clean.offsetX,offsetY:clean.offsetY,subjectBounds,
    baseScale:masterPlacement.scale,scaleMultiplier:hasOverride?clean.anchorScale:1,
    anchor:guide?anchor:"shared",anchorReference:guide,
  });
  if(!result)return null;
  const output={...result,animationOverride:hasOverride,autoAnchor:guide?anchor:"shared"};
  if(usesCharacterCoreMeasurement(animationName)){
    const core=(sameAspect&&master.poseReferences?.idle)||reference;
    output.fxCoreRect={x:core.x*sourceWidth,y:core.y*sourceHeight,width:core.width*sourceWidth,height:core.height*sourceHeight};
    // Refuse QC success if there is no space to keep the entire source FX.
    output.fxOverflow=!computeLockedFxDrawRegions(output,targetWidth,targetHeight);
    output.lockedOverflow=output.lockedOverflow||output.fxOverflow;
  }
  return output;
}

export function createLockedReferenceMaster(reference) {
  const ref=normalizeLockedReference(reference);
  if (!ref) return null;
  // Resolution-independent calibration uses a nominal source of height 1000.
  const sh=1000, sw=ref.aspect*sh;
  const placement=computeLockedReferencePlacement(ref,sw,sh);
  return { ...CHARACTER_STANDARDIZATION_DEFAULTS,version:1,
    referenceWidthRatio:ref.poseReferences?.idle?.width??ref.width,referenceHeightRatio:ref.poseReferences?.idle?.height??ref.height,
    normalizedSourceScale:placement.scale*sh/512,lockedReference:true };
}

export function characterScaleDeviation(placement, masterProfile, sourceHeight, targetHeight = 512) {
  if (!placement || !masterProfile) return null;
  const sourceH = finitePositive(sourceHeight, targetHeight);
  const targetH = finitePositive(targetHeight, 512);
  const expected = finitePositive(masterProfile.normalizedSourceScale, 1) * targetH / sourceH;
  if (expected <= 0) return null;
  return (Number(placement.scale) / expected) - 1;
}
