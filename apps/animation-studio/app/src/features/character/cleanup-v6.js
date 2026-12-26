function clamp01(value) {
  return Math.max(0, Math.min(1, Number(value) || 0));
}

function rgbDistance(red, green, blue, key) {
  const dr = red - key.red;
  const dg = green - key.green;
  const db = blue - key.blue;
  return Math.sqrt(dr * dr + dg * dg + db * db);
}

function colorToAlpha(red, green, blue, key) {
  const channelAlpha = (channel, keyChannel) => {
    if (channel >= keyChannel) {
      return keyChannel >= 255 ? 0 : (channel - keyChannel) / Math.max(1, 255 - keyChannel);
    }
    return keyChannel <= 0 ? 0 : (keyChannel - channel) / Math.max(1, keyChannel);
  };
  return clamp01(Math.max(
    channelAlpha(red, key.red),
    channelAlpha(green, key.green),
    channelAlpha(blue, key.blue),
  ));
}

function recoverChannel(observed, key, alpha) {
  if (alpha <= 0.001) return 0;
  return Math.max(0, Math.min(255, Math.round((observed - key * (1 - alpha)) / alpha)));
}

function forEachNeighbour(width, height, pixel, callback) {
  const x = pixel % width;
  const y = Math.floor(pixel / width);
  for (let oy = -1; oy <= 1; oy += 1) {
    const ny = y + oy;
    if (ny < 0 || ny >= height) continue;
    for (let ox = -1; ox <= 1; ox += 1) {
      if (ox === 0 && oy === 0) continue;
      const nx = x + ox;
      if (nx < 0 || nx >= width) continue;
      callback(ny * width + nx);
    }
  }
}

export function estimateEdgeBackgroundKey(data, width, height, { edgeFraction = 0.18, bucketSize = 8 } = {}) {
  if (!data || !width || !height) return null;
  const edgeBand = Math.max(2, Math.round(Math.min(width, height) * edgeFraction));
  /** @type {Map<string, { count: number, red: number, green: number, blue: number }>} */
  const buckets = new Map();
  let eligible = 0;

  const sample = (x, y) => {
    const index = (y * width + x) * 4;
    if ((data[index + 3] ?? 255) < 200) return;
    const red = data[index];
    const green = data[index + 1];
    const blue = data[index + 2];
    const qr = Math.floor(red / bucketSize);
    const qg = Math.floor(green / bucketSize);
    const qb = Math.floor(blue / bucketSize);
    const key = `${qr}:${qg}:${qb}`;
    const bucket = buckets.get(key) ?? { count: 0, red: 0, green: 0, blue: 0 };
    bucket.count += 1;
    bucket.red += red;
    bucket.green += green;
    bucket.blue += blue;
    buckets.set(key, bucket);
    eligible += 1;
  };

  for (let y = 0; y < height; y += 1) {
    for (let x = 0; x < width; x += 1) {
      if (x >= edgeBand && x < width - edgeBand && y >= edgeBand && y < height - edgeBand) continue;
      sample(x, y);
    }
  }

  const rankedBuckets = [...buckets.values()].sort((left, right) => right.count - left.count);
  const best = rankedBuckets[0];
  if (!best || best.count < Math.max(8, eligible * 0.05)) return null;

  return {
    red: best.red / best.count,
    green: best.green / best.count,
    blue: best.blue / best.count,
    confidence: eligible > 0 ? best.count / eligible : 0,
  };
}

export function isClassicGreenKey(keyColor) {
  if (!keyColor) return false;
  const { red, green, blue } = keyColor;
  const maxRedBlue = Math.max(red, blue);
  const minChannel = Math.min(red, green, blue);
  const maxChannel = Math.max(red, green, blue);
  const saturation = maxChannel <= 0 ? 0 : (maxChannel - minChannel) / maxChannel;
  return green >= 45 && green - maxRedBlue >= 18 && green >= red * 1.28 && green >= blue * 1.22 && saturation >= 0.35;
}

// Normal blue-screen clips need luminance-invariant matching: a shadow can
// have the same chromaticity as the sampled screen but be far away in RGB.
export function isClassicBlueKey(key) {
  if (!key) return false;
  const { red: r, green: g, blue: b } = key;
  return b >= 65 && b - g >= 25 && b - r >= 60 && r <= g + 12
    && (b - Math.min(r, g)) / b >= 0.55;
}

function blueChromaMatch(r, g, b, key, tolerance, shadowCut = 50, enclosed = false) {
  if (!isClassicBlueKey(key) || b < 8 || b - g < 5 || b - r < 8) return false;
  const range = b - r;
  const hue = (g - r) / range;
  const keyHue = (key.green - key.red) / (key.blue - key.red);
  // Dark compressed shadows have quantized chroma; allow a small extra
  // hue margin only at low luminance. Cyan and purple remain outside the gate.
  const darkMargin = b < 50 ? (1 - b / 50) * 0.11 * shadowCut / 100 : 0;
  const hueTolerance = (enclosed ? 0.085 + tolerance * 0.10 : 0.10 + tolerance * 0.15) + darkMargin;
  const minSaturation = enclosed ? 0.65 - tolerance * 0.10 : 0.65 - tolerance * 0.16;
  const minBrightness = 8 + (1 - shadowCut / 100) * 8;
  return b >= minBrightness && range / b >= minSaturation
    && hue >= Math.max(-0.03, keyHue - hueTolerance)
    && hue <= Math.min(0.70, keyHue + hueTolerance);
}

export function isSampledKeySpill(r, g, b, a, key, nearTransparent = false) {
  if (a <= 0) return false;
  // Dark screen-colored pixels deep inside an opaque face are not evidence
  // of spill. Flag dark candidates only on the boundary of transparent areas.
  if (isClassicBlueKey(key)) return (b>=Math.max(75,key.blue*.30)||nearTransparent) && blueChromaMatch(r, g, b, key, 0.65, 100);
  return (!key || isClassicGreenKey(key)) && g - Math.max(r, b) > 4;
}

function adaptiveBlueBackgroundMatte(image, preset) {
  const { data, width, height } = image;
  const key = preset.keyColor;
  const count = width * height;
  const source = new Uint8ClampedArray(data);
  const candidate = new Uint8Array(count);
  const removed = new Uint8Array(count);
  const queue = new Int32Array(count);
  const cut = clamp01(Number(preset.chromaSensitivity ?? 50) / 100);
  const tolerance = clamp01(Number(preset.keyTolerance ?? 45) / 100);
  const strength = Math.max(0.5, Math.min(1.5, Number(preset.strength ?? 1)));
  const protect = clamp01(Number(preset.foregroundProtect ?? 70) / 100);
  const tuned = clamp01((tolerance * 0.65 + cut * 0.35) * strength + (0.7 - protect) * 0.25);
  const shadow = Math.max(0, Math.min(100, Number(preset.shadowCut ?? 50)));
  const enclosed = clamp01(Number(preset.interiorCut ?? 100) / 100);
  const despill = clamp01(Number(preset.despill ?? 100) / 100);
  let head = 0;
  let tail = 0;
  let removedPixels = 0;
  let softenedPixels = 0;
  for (let p = 0; p < count; p++) {
    const i = p * 4;
    if (source[i + 3] <= 20 || blueChromaMatch(source[i], source[i+1], source[i+2], key, tuned, shadow)) candidate[p] = 1;
  }
  const enqueue = (p) => {
    if (candidate[p] && !removed[p]) {
      removed[p] = 1;
      queue[tail++] = p;
    }
  };
  for (let x = 0; x < width; x++) { enqueue(x); enqueue((height - 1)*width+x); }
  for (let y = 0; y < height; y++) { enqueue(y*width); enqueue(y*width+width-1); }
  while (head < tail) forEachNeighbour(width, height, queue[head++], enqueue);

  // Dark chromaticity alone cannot identify an enclosed background hole:
  // the black face/screen can have the same hue at very low luminance.
  // Only cut an enclosed connected component when it contains a convincing
  // population of brighter, saturated sampled-screen pixels. Pure dark
  // enclosed components remain foreground, even at 100% shadow cut.
  const enclosedMask = new Uint8Array(count);
  if (enclosed > 0) {
    const visited = new Uint8Array(count);
    const keyHue = (key.green-key.red)/(key.blue-key.red);
    const qualifies = (p) => {
      const i=p*4;
      return !removed[p] && source[i+3]>20 && blueChromaMatch(source[i],source[i+1],source[i+2],key,tuned,shadow,true);
    };
    for (let start=0; start<count; start++) {
      if (visited[start] || !qualifies(start)) continue;
      head=0; tail=0;
      visited[start]=1; queue[tail++]=start;
      let strong=0;
      while(head<tail) {
        const p=queue[head++], i=p*4;
        const r=source[i],g=source[i+1],b=source[i+2];
        if(b>=Math.max(75,key.blue*.42) && (b-r)/b>=.8 && Math.abs((g-r)/(b-r)-keyHue)<=.10) strong++;
        forEachNeighbour(width,height,p,(q)=>{
          if(!visited[q] && qualifies(q)) {visited[q]=1;queue[tail++]=q;}
        });
      }
      if(strong>=Math.max(1,Math.ceil(tail*.08))) {
        for(let q=0;q<tail;q++) enclosedMask[queue[q]]=1;
      }
    }
  }
  for (let p = 0; p < count; p++) {
    const i=p*4, a=source[i+3];
    if (a<=20) continue;
    if (removed[p]) {
      data.fill(0,i,i+4);
      removedPixels++;
    } else if (enclosedMask[p]) {
      data[i+3]=Math.round(a*(1-enclosed));
      if(data[i+3]<=10){data.fill(0,i,i+4);removed[p]=1;removedPixels++;}
      else softenedPixels++;
    }
  }

  // Remove a bounded fringe of compressed screen color around already removed
  // opaque background. Do not expand from transparent canvas padding or
  // erase unrelated blue details in the subject interior.
  for (let pass = 0; pass < 2; pass++) {
    const fringe = [];
    for (let p = 0; p < count; p++) {
      const i=p*4;
      if (removed[p] || source[i+3]<200 || data[i+3]<=20) continue;
      if (!blueChromaMatch(source[i], source[i+1], source[i+2], key,
        Math.min(1,tuned+0.18), Math.min(100,shadow+35))) continue;
      let adjacent=false;
      forEachNeighbour(width,height,p,(q)=>{ if(removed[q] && source[q*4+3]>=200) adjacent=true; });
      if(adjacent) fringe.push(p);
    }
    if (!fringe.length) break;
    for (const p of fringe) { removed[p]=1; data.fill(0,p*4,p*4+4); removedPixels++; }
  }

  // Refine only the one-pixel boundary of removed screen. Fit the observed
  // color to nearby actual background and opaque subject RGB, rather than
  // subtracting a fixed blue channel (which can create yellow/ochre halos).
  const edge = new Uint8Array(count);
  for (let p = 0; p < count; p++) {
    if (removed[p] || source[p*4+3] < 200) continue;
    forEachNeighbour(width, height, p, (q) => { if (removed[q] && source[q*4+3] >= 200) edge[p] = 1; });
  }
  for (let p = 0; p < count; p++) {
    if (!edge[p]) continue;
    const i = p*4, x = p%width, y = Math.floor(p/width);
    let bg = -1, bgDistance = Infinity;
    forEachNeighbour(width, height, p, (q) => {
      if (!removed[q] || source[q*4+3] < 200) return;
      const d = rgbDistance(source[i], source[i+1], source[i+2], {red:source[q*4],green:source[q*4+1],blue:source[q*4+2]});
      if (d < bgDistance) { bgDistance = d; bg = q*4; }
    });
    if (bg < 0) continue;
    let best = null;
    for (let dy=-2; dy<=2; dy++) for (let dx=-2; dx<=2; dx++) {
      const nx=x+dx, ny=y+dy;
      if (nx<0 || nx>=width || ny<0 || ny>=height) continue;
      const q=ny*width+nx, j=q*4;
      if (q===p || removed[q] || candidate[q] || edge[q] || source[j+3]<245) continue;
      const vr=source[j]-source[bg], vg=source[j+1]-source[bg+1], vb=source[j+2]-source[bg+2];
      const norm=vr*vr+vg*vg+vb*vb;
      if(norm<2500) continue;
      const dr=source[i]-source[bg], dg=source[i+1]-source[bg+1], db=source[i+2]-source[bg+2];
      const alpha=(dr*vr+dg*vg+db*vb)/norm;
      if(alpha<0.04 || alpha>0.93) continue;
      const residual=Math.hypot(dr-alpha*vr,dg-alpha*vg,db-alpha*vb);
      if(residual>15) continue;
      const score=residual + Math.hypot(dx,dy)*2;
      if(!best || score<best.score) best={score,alpha,j};
    }
    if(!best) continue;
    data[i+3]=Math.round(source[i+3]*best.alpha);
    if(data[i+3]<=10) { data.fill(0,i,i+4); removedPixels++; continue; }
    for(let c=0;c<3;c++) data[i+c]=Math.round(source[i+c]*(1-despill)+source[best.j+c]*despill);
    softenedPixels++;
  }
  return { removedPixels, softenedPixels, keyColor:key };
}

/**
 * Auto matte for a flat solid background of any color (gray, white, blue, etc.).
 * It samples one solid key color, grows only from the exterior canvas border, then
 * uses color-to-alpha to recover antialiased hair/lace instead of treating every
 * foreground edge as opaque. This is intentionally skipped for FX/glow clips.
 */
export function autoSolidBackgroundMatte(image, preset) {
  if (!image?.data || !preset?.keyColor) {
    return { removedPixels: 0, softenedPixels: 0, keyColor: preset?.keyColor ?? null };
  }

  if (isClassicBlueKey(preset.keyColor) && !preset.preserveGlow && preset.presetName !== "fx") {
    return adaptiveBlueBackgroundMatte(image, preset);
  }
  const { data, width, height } = image;
  const key = preset.keyColor;
  const pixelCount = width * height;
  const distance = new Int16Array(pixelCount);
  distance.fill(-1);
  const queue = new Int32Array(pixelCount);
  let head = 0;
  let tail = 0;

  const cut = clamp01((Number(preset.chromaSensitivity) || 50) / 100);
  const tolerance = clamp01((Number(preset.keyTolerance) || 45) / 100);
  const preserveGlow = Boolean(preset.preserveGlow || preset.presetName === "fx");
  const blueFxSource = preserveGlow && isClassicBlueKey(key) ? new Uint8ClampedArray(data) : null;
  const hardDistance = 5 + cut * 10 + tolerance * 4;
  const softDistance = hardDistance + 10 + tolerance * 18;
  const maxDistance = 4 + Math.round(tolerance * 3);
  // FX sources such as Appear/Disappear often contain pale semi-transparent light
  // over a neutral gray/white backdrop. Keep much fainter color-to-alpha edges
  // than a normal character matte while still removing pixels that match the key.
  const hardAlphaCut = preserveGlow ? 0.045 : 0.18;
  const softAlphaCut = preserveGlow ? 0.995 : 0.94;
  const propagationAlpha = preserveGlow ? 0.08 : 0.30;
  const opaqueStopAlpha = preserveGlow ? 0.985 : 0.90;

  const qualifiesAsSeed = (pixel) => {
    const index = pixel * 4;
    if (data[index + 3] <= 20) return true;
    return rgbDistance(data[index], data[index + 1], data[index + 2], key) <= softDistance;
  };

  const enqueueSeed = (pixel) => {
    if (pixel < 0 || pixel >= pixelCount || distance[pixel] >= 0 || !qualifiesAsSeed(pixel)) return;
    distance[pixel] = 0;
    queue[tail++] = pixel;
  };

  for (let x = 0; x < width; x += 1) {
    enqueueSeed(x);
    enqueueSeed((height - 1) * width + x);
  }
  for (let y = 0; y < height; y += 1) {
    enqueueSeed(y * width);
    enqueueSeed(y * width + width - 1);
  }

  let removedPixels = 0;
  let softenedPixels = 0;
  while (head < tail) {
    const pixel = queue[head++];
    const pixelDistance = distance[pixel];
    const index = pixel * 4;
    const currentAlpha = data[index + 3];
    const red = data[index];
    const green = data[index + 1];
    const blue = data[index + 2];
    const distanceToKey = rgbDistance(red, green, blue, key);
    const estimatedAlpha = colorToAlpha(red, green, blue, key);

    let targetAlpha = currentAlpha;
    if (distanceToKey <= hardDistance || estimatedAlpha <= hardAlphaCut) {
      targetAlpha = 0;
    } else if (distanceToKey <= softDistance || estimatedAlpha < softAlphaCut) {
      targetAlpha = Math.min(currentAlpha, Math.round(estimatedAlpha * 255));
    }

    if (targetAlpha < currentAlpha) {
      if (targetAlpha <= 10) {
        data[index] = 0;
        data[index + 1] = 0;
        data[index + 2] = 0;
        data[index + 3] = 0;
        removedPixels += 1;
      } else {
        const alpha = targetAlpha / 255;
        data[index] = recoverChannel(red, key.red, alpha);
        data[index + 1] = recoverChannel(green, key.green, alpha);
        data[index + 2] = recoverChannel(blue, key.blue, alpha);
        data[index + 3] = targetAlpha;
        softenedPixels += 1;
      }
    }

    forEachNeighbour(width, height, pixel, (next) => {
      if (distance[next] >= 0) return;
      const nextIndex = next * 4;
      const nextAlpha = data[nextIndex + 3];
      const nextDistanceToKey = rgbDistance(data[nextIndex], data[nextIndex + 1], data[nextIndex + 2], key);
      const nextEstimatedAlpha = colorToAlpha(data[nextIndex], data[nextIndex + 1], data[nextIndex + 2], key);

      // Background core propagates without a distance limit. Only the transition
      // from background into semi-transparent subject edges is bounded.
      const backgroundCore = nextAlpha <= 20
        || nextDistanceToKey <= softDistance
        || nextEstimatedAlpha <= propagationAlpha;
      if (backgroundCore) {
        distance[next] = 0;
        queue[tail++] = next;
        return;
      }

      if (pixelDistance >= maxDistance || nextEstimatedAlpha > opaqueStopAlpha) return;
      distance[next] = pixelDistance + 1;
      queue[tail++] = next;
    });
  }

  // Remove completely flat enclosed background holes only when they are essentially
  // identical to the sampled key. This keeps gray/white costume details intact.
  const enclosedCut = clamp01((Number(preset.interiorCut) || 0) / 100);
  if (enclosedCut > 0) {
    const enclosedDistance = Math.max(2.5, hardDistance * 0.45);
    for (let pixel = 0; pixel < pixelCount; pixel += 1) {
      const index = pixel * 4;
      if (data[index + 3] <= 20) continue;
      if (rgbDistance(data[index], data[index + 1], data[index + 2], key) > enclosedDistance) continue;
      const nextAlpha = Math.round(data[index + 3] * (1 - enclosedCut));
      data[index + 3] = nextAlpha < 12 ? 0 : nextAlpha;
      if (data[index + 3] === 0) {
        data[index] = 0;
        data[index + 1] = 0;
        data[index + 2] = 0;
        removedPixels += 1;
      }
    }
  }

  // Blue-screen glow can illuminate an entire backdrop beyond the connected
  // matte's RGB-distance cutoff. Treat screen-hued luminous pixels as a
  // translucent mixture, not an opaque sheet. Unmix the sampled screen and
  // keep the RGB energy of actual light. Dark facial detail, white fur,
  // purple material and cyan highlights are not part of this hue gate.
  if (blueFxSource) {
    const keyHue = (key.green-key.red)/(key.blue-key.red);
    const strength = Math.max(0.5, Math.min(1.5, Number(preset.strength ?? 1)));
    const channelContribution = (value, bg) => Math.max(0, Math.abs(value-bg)-5) / Math.max(48, value>=bg ? 255-bg : bg);
    for(let p=0;p<pixelCount;p++) {
      const i=p*4;
      if(data[i+3]<=10 || blueFxSource[i+3]<180) continue;
      const r=blueFxSource[i],g=blueFxSource[i+1],b=blueFxSource[i+2];
      if(b<Math.max(150,key.blue*.65)||b-r<90||b-g<38||(b-r)/b<.54) continue;
      const hue=(g-r)/(b-r);
      if(Math.abs(hue-keyHue)>.20) continue;
      const alpha=clamp01(Math.max(channelContribution(r,key.red),channelContribution(g,key.green),channelContribution(b,key.blue))/strength);
      const nextAlpha=Math.min(data[i+3],Math.round(255*alpha));
      if(nextAlpha>=data[i+3])continue;
      if(nextAlpha<=10){data.fill(0,i,i+4);removedPixels++;continue;}
      data[i+3]=nextAlpha;
      data[i]=recoverChannel(r,key.red,nextAlpha/255);
      data[i+1]=recoverChannel(g,key.green,nextAlpha/255);
      data[i+2]=recoverChannel(b,key.blue,nextAlpha/255);
      softenedPixels++;
    }
  }
  return { removedPixels, softenedPixels, keyColor: key };
}
