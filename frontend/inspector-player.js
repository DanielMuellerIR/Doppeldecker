import { glyph } from "./glyphs.js";
import { t } from "./i18n.js";

function clock(seconds) {
  if (!Number.isFinite(seconds)) return "–:––";
  const whole = Math.max(0, Math.floor(seconds));
  const pad = n => String(n).padStart(2, "0");
  const hours = Math.floor(whole / 3600);
  return (hours ? hours + ":" : "") + pad(Math.floor(whole / 60) % 60) + ":" + pad(whole % 60);
}

function control(label, content, action) {
  const button = document.createElement("button");
  button.type = "button";
  button.title = label;
  button.setAttribute("aria-label", label);
  button.append(content);
  button.onclick = action;
  return button;
}

function slider(label, max, step, apply) {
  const input = document.createElement("input");
  input.type = "range";
  input.min = "0";
  input.max = String(max);
  input.step = String(step);
  input.setAttribute("aria-label", label);
  input.title = label;
  input.oninput = () => apply(input.valueAsNumber);
  return input;
}

// Nur vom System tatsächlich gemeldete Spuren anbieten. Kapitel und
// Metadatenspuren dürfen nicht versehentlich als Untertitel erscheinen.
function trackChoice(media, audio) {
  const select = document.createElement("select");
  select.setAttribute("aria-label", audio ? t("ws.inspector.audioTrack") : t("ws.inspector.subtitles"));
  const list = audio ? media.audioTracks : media.textTracks;
  function refresh() {
    const tracks = Array.from(list ?? []).filter(track => audio || ["subtitles", "captions"].includes(track.kind));
    select.hidden = tracks.length < (audio ? 2 : 1);
    if (select.hidden) return;
    select.replaceChildren();
    if (!audio) select.add(new Option(t("ws.inspector.off"), "-1"));
    tracks.forEach((track, i) => {
      const label = track.label || track.language || String(i + 1);
      const option = new Option(label, String(i));
      select.add(option);
      if (audio ? track.enabled : track.mode === "showing") option.selected = true;
    });
    select.onchange = () => {
      const selected = Number(select.value);
      tracks.forEach((track, i) => {
        if (audio) track.enabled = selected === i;
        else track.mode = selected === i ? "showing" : "disabled";
      });
    };
  }
  media.addEventListener("loadedmetadata", refresh);
  list?.addEventListener("addtrack", refresh);
  list?.addEventListener("removetrack", refresh);
  list?.addEventListener("change", refresh);
  refresh();
  return select;
}

// Im schmalen Inspektor verdeckte der Systemplayer fast das gesamte Bild.
// Die eigene Steuerung sitzt darunter, im Vollbild übernimmt das System.
export function setupPlayer(media, { mime, local, showInfo }) {
  const video = media instanceof HTMLVideoElement;
  const bar = document.createElement("div");
  bar.className = "inspector-player";
  const position = document.createElement("span");
  position.className = "inspector-time";
  const play = control("", "", toggle);
  const info = control(t("ws.inspector.informationTab"), "", showInfo);
  info.className = "inspector-media-info";
  const seek = slider(t("ws.inspector.seek"), 0, 0.1, value => { media.currentTime = value; });
  seek.className = "inspector-seek";
  const mute = control("", "", () => {
    if (!media.volume) { media.volume = 1; media.muted = false; }
    else media.muted = !media.muted;
  });
  const volume = slider(t("ws.inspector.volume"), 1, 0.05, value => {
    media.volume = value;
    media.muted = !value;
  });
  function syncVolume() {
    const muted = media.muted || !media.volume;
    mute.title = muted ? t("ws.inspector.unmute") : t("ws.inspector.mute");
    mute.setAttribute("aria-label", mute.title);
    mute.replaceChildren(glyph(muted ? "muted" : "sound"));
    volume.value = String(media.muted ? 0 : media.volume);
  }
  const controls = document.createElement("div");
  controls.className = "inspector-transport";
  controls.append(play, control(t("ws.inspector.backward"), "−10", () => jump(-10)),
    control(t("ws.inspector.forward"), "+10", () => jump(10)), mute, volume);
  media.controls = false;
  media.tabIndex = -1;
  if (video) {
    media.addEventListener("click", () => { if (!media.controls) toggle(); });
    if (document.fullscreenEnabled || media.webkitEnterFullscreen) {
      const fullscreen = control(t("ws.inspector.fullscreen"), glyph("fullscreen"), async () => {
        try {
          if (document.fullscreenEnabled) await media.requestFullscreen();
          else media.webkitEnterFullscreen();
        } catch { fullscreen.hidden = true; }
      });
      controls.append(fullscreen);
      media.addEventListener("fullscreenchange", () => { media.controls = document.fullscreenElement === media; });
    }
  } else media.hidden = true;
  bar.append(seek, controls, info, position, trackChoice(media, true), trackChoice(media, false));
  media.after(bar);

  function syncPlay() {
    const label = media.paused ? t("ws.inspector.play") : t("ws.inspector.pause");
    play.setAttribute("aria-label", label);
    play.title = label;
    play.replaceChildren(glyph(media.paused ? "play" : "pause"));
  }
  function syncTime() {
    position.textContent = clock(media.currentTime) + " / " + clock(media.duration);
    seek.value = String(media.currentTime);
    seek.setAttribute("aria-valuetext", position.textContent);
  }
  function metadata() {
    const resolution = video && media.videoWidth ? media.videoWidth + " × " + media.videoHeight : "";
    const format = mime === "video/quicktime" ? "MOV" : mime.split("/")[1].toUpperCase();
    const description = [format, resolution].filter(Boolean).join(" · ");
    info.replaceChildren(glyph("info"), description);
    info.setAttribute("aria-label", info.title + " · " + description);
    seek.disabled = !Number.isFinite(media.duration);
    seek.max = seek.disabled ? "0" : String(media.duration);
    syncTime();
  }
  function jump(seconds) {
    if (!Number.isFinite(media.duration)) return;
    // currentTime erhält den Pausenzustand. Wiederholte Tastendrücke
    // addieren sich auch während der Player den angeforderten Bereich liest.
    media.currentTime = Math.max(0, Math.min(media.duration, media.currentTime + seconds));
    syncTime();
  }
  function toggle() {
    if (media.paused) void media.play().catch(syncPlay);
    else media.pause();
  }
  media.addEventListener("timeupdate", syncTime);
  media.addEventListener("durationchange", metadata);
  media.addEventListener("loadedmetadata", metadata);
  media.addEventListener("resize", metadata);
  media.addEventListener("play", syncPlay);
  media.addEventListener("pause", syncPlay);
  media.addEventListener("volumechange", syncVolume);
  metadata();
  syncPlay();
  syncVolume();
  if (video) {
    media.playsInline = true;
    if (local) {
      // Manche WebViews erlauben den ersten Start nur stumm. Die normale
      // Tonsteuerung bleibt dann zum Einschalten des Tons sichtbar.
      void media.play().catch(async error => {
        if (error.name !== "NotAllowedError" || !media.isConnected || !media.hasAttribute("src")
            || media.closest("[hidden], .sync-mode")) return;
        media.muted = true;
        await media.play().catch(syncPlay);
      });
    }
  }
  return function handleKey(event) {
    if (event.altKey || event.shiftKey) return false;
    const modified = event.metaKey || event.ctrlKey;
    if (modified && event.key === "ArrowUp") jump(60);
    else if (modified && event.key === "ArrowDown") jump(-60);
    else if (!modified && event.key === "ArrowLeft") jump(-10);
    else if (!modified && event.key === "ArrowRight") jump(10);
    else if (!modified && event.code === "KeyK") {
      if (!event.repeat) toggle();
    } else return false;
    return true;
  };
}
