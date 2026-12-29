// Only bounded numbers and verified capture mode IDs cross from the camera
// core into an interface. Device names, error text and labels never become
// markup.
function parse(raw) {
  if (typeof raw !== "string" || !raw.length || raw.length > 131072) return null
  try {
    const data = JSON.parse(raw)
    return data && typeof data === "object" && !Array.isArray(data) ? data : null
  } catch (e) {
    return null
  }
}

function zoom(controls) {
  const value = controls && controls.zoom
  if (!value || value.enable !== 1 || !Number.isFinite(value.cur)
      || !Number.isFinite(value.min) || !Number.isFinite(value.max)
      || value.min < 1 || value.max > 4 || value.min >= value.max
      || value.cur < value.min || value.cur > value.max) return null
  return { value: value.cur, min: value.min, max: value.max }
}

function mode(item) {
  if (!item || typeof item.id !== "string" || !/^[1-9]\d{1,3}x[1-9]\d{1,3}@[1-9]\d{0,2}(\.\d{1,6})?$/.test(item.id)) return null
  const parts = item.id.split(/[x@]/)
  if (Number(parts[0]) !== item.width || Number(parts[1]) !== item.height
      || item.width > 4096 || item.height > 4096 || !Number.isFinite(item.fps)
      || item.fps > 240 || Math.abs(item.fps - Number(parts[2])) > 0.001) return null
  const known = ["MJPG", "NV12", "YUYV"]
  if (!known.includes(item.format)) return null
  const formats = Array.isArray(item.formats) ? known.filter(f => item.formats.includes(f)) : []
  return {id: item.id, width: item.width, height: item.height, fps: item.fps, format: item.format, formats: formats}
}

function video(data) {
  if (!data || !Array.isArray(data.modes) || data.modes.length > 12) return null
  const current = mode(data.current)
  const choices = data.modes.map(mode).filter(item => item !== null)
  if (!current || !choices.some(item => item.id === current.id)) return null
  return {current: current, choices: choices}
}

// Limit both the shape and size of data reaching the shell. In particular,
// no camera string is a path for an Image or a rich text source.
function bounded(value, max) {
  return typeof value === "string" && value.length <= max
}

function cameraControls(data) {
  if (!data || typeof data !== "object" || Array.isArray(data)) return null
  const out = {}
  const regular = ["aperture", "iso", "shutter", "wb", "contrast", "saturation", "sharpness", "ev", "flicker", "face", "lock", "zoom"]
  for (const key of regular) {
    const spec = data[key]
    if (!spec) continue
    if (![1, 2].includes(spec.enable) || !Number.isFinite(spec.cur)) return null
    if (key === "zoom" && spec.enable === 1 && !zoom(data)) return null
    if (spec.list !== undefined) {
      if (!Array.isArray(spec.list) || spec.list.length > 512 || !spec.list.every(s => bounded(s, 64))
          || !Number.isInteger(spec.cur) || spec.cur < 0 || spec.cur >= spec.list.length) return null
    } else if (key !== "face" && (![spec.min, spec.max, spec.step].every(Number.isFinite)
               || spec.min >= spec.max || spec.step <= 0 || spec.cur < spec.min || spec.cur > spec.max)) return null
    out[key] = spec
  }
  for (const key of ["spot", "crop"]) {
    const spec = data[key]
    if (!spec) continue
    if (![spec.baseWidth, spec.baseHeight].every(n => Number.isInteger(n) && n > 0 && n <= 16384)) return null
    const values = key === "crop" ? [spec.cx, spec.cy, spec.cw, spec.ch, spec.digitalZoom] : [spec.centerX, spec.centerY]
    if (!values.every(n => Number.isFinite(n) && n >= 0 && n <= 16384)) return null
    out[key] = spec
  }
  if (data.tone) {
    const tone = data.tone
    if (typeof tone.open !== "boolean" || !Array.isArray(tone.list) || tone.list.length > 24
        || !tone.list.every(c => c && [c.color, c.phase, c.saturation, c.value].every(Number.isFinite))) return null
    out.tone = tone
  }
  return out
}

function firmwareVersion(value) {
  return bounded(value, 41) && /^[0-9]{1,6}([.][0-9]{1,6}){1,5}$/.test(value)
}

function firmwareUpdate(info) {
  const status = info?.status
  if (["checking", "unlisted", "offline", "invalid"].includes(status)) return {status}
  if (["newer", "matches", "ahead", "listed"].includes(status) && firmwareVersion(info.latest))
    return {status, latest: info.latest}
  return {}
}

function deviceInfo(info) {
  if (!info || typeof info !== "object" || Array.isArray(info)) return {}
  const result = {}
  if (firmwareVersion(info.firmware))
    result.firmware = info.firmware
  if (Number.isInteger(info.mbps) && info.mbps > 0 && info.mbps <= 100000) result.mbps = info.mbps
  if (bounded(info.error, 2048)) result.error = info.error
  for (const key of ["profiles", "unavailable"]) {
    if (Array.isArray(info[key]) && info[key].length <= 16 && info[key].every(n => bounded(n, 96)))
      result[key] = info[key]
  }
  const mic = info.microphone
  if (mic && bounded(mic.error, 2048)) result.microphone = {error: mic.error}
  else if (mic && Number.isInteger(mic.level) && mic.level >= 0 && mic.level <= 100 && typeof mic.mute === "boolean")
    result.microphone = {level: mic.level, mute: mic.mute, levelWritable: mic.levelWritable === true, muteWritable: mic.muteWritable === true}
  return result
}

function snapshot(raw) {
  const data = parse(raw)
  if (!data || !Number.isInteger(data.seq) || data.seq < 0 || !Number.isInteger(data.camera)) return null
  for (const key of ["online", "busy", "cropPending", "canUndo", "canRedo", "needsAccess", "authorizing",
                     "demo", "running", "configuring"]) {
    if (typeof data[key] !== "boolean") return null
  }
  if (!bounded(data.video, 48) || (data.video && !/^\/dev\/video\d+$/.test(data.video))
      || !bounded(data.hid, 48) || (data.hid && !/^\/dev\/hidraw\d+$/.test(data.hid))
      || !bounded(data.error, 2048) || !bounded(data.previewError, 2048)
      || !Array.isArray(data.presets) || data.presets.length !== 3 || !data.presets.every(name => bounded(name, 36))
      || !Array.isArray(data.matches) || data.matches.length !== 3 || !data.matches.every(ok => typeof ok === "boolean")) return null
  const controls = cameraControls(data.controls)
  if (!controls || !data.videoModes || !bounded(data.videoModes.error, 2048)) return null
  const modes = video(data.videoModes)
  data.videoModes = {current: modes ? modes.current : {}, modes: modes ? modes.choices : [], error: data.videoModes.error}
  data.controls = controls
  data.details = deviceInfo(data.details)
  data.firmwareUpdate = firmwareUpdate(data.firmwareUpdate)
  data.readingDetails = data.readingDetails === true
  return data
}

// The core's one notice outside the state: the camera has been removed.
function unplugged(raw) {
  return parse(raw)?.event === "unplugged"
}

// A picture is a whole JPEG, from its first marker to its last. An Image
// that cannot read its source writes that source, here the picture, to the log.
function picture(line) {
  if (typeof line !== "string" || line.length > 699053 || line.length % 4 !== 1 || !line.startsWith("@/9j/")
      || !/^@[A-Za-z0-9+/]+={0,2}$/.test(line)
      || !/(?:[Pfv/]\/Z|\/9k=|[DHLPTXbfjnrvz37/]\/2Q==)$/.test(line.slice(-6))) return ""
  return "data:image/jpeg;base64," + line.slice(1)
}
