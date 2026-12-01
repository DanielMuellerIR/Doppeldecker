import { $, fmtTransferBytes } from "./ui-utils.js";

const DETAIL_DELAY = 1000;
const RATE_WINDOW = 2000;

function duration(seconds) {
  const whole = Math.floor(seconds);
  const hours = Math.floor(whole / 3600);
  const minutes = Math.floor(whole / 60) % 60;
  if (hours) return `${hours} h ${minutes} min`;
  return minutes ? `${minutes} min ${whole % 60} s` : `${whole} s`;
}

function speed(bytesPerSecond) {
  return bytesPerSecond == null ? "—" : `${fmtTransferBytes(Math.round(bytesPerSecond))}/s`;
}

export function createTransferDetails() {
  const details = $("#transfer-details");
  const compactRate = $("#transfer-rate");
  const fields = Object.fromEntries(Array.from(details.querySelectorAll("[data-transfer]"),
    field => [field.dataset.transfer, field]));
  let transfer;
  let timer;
  let pausable = false;

  function reset() {
    clearInterval(timer);
    transfer = undefined;
    compactRate.hidden = true;
    details.hidden = true;
    details.open = false;
  }

  function start(context) {
    reset();
    pausable = Boolean(context?.pausable);
  }

  function render(now) {
    const { progress, samples, startedAt, initialBytes, initialFiles, lastFileAt, finishedAt } = transfer;
    const elapsed = ((finishedAt ?? now) - startedAt) / 1000;
    if (elapsed * 1000 < DETAIL_DELAY) return;
    const bytes = progress.bytes_done - initialBytes;
    const files = progress.files_done - initialFiles;
    const average = bytes > 0 ? bytes / elapsed : null;
    while (samples.length > 1 && samples[1].time <= now - RATE_WINDOW) samples.shift();
    const windowStart = samples[0];
    const isCopying = finishedAt == null && progress.phase === "copy";
    const rate = isCopying && now > windowStart.time
      ? (progress.bytes_done - windowStart.bytes) * 1000 / (now - windowStart.time)
      : null;
    const bytesLeft = progress.bytes_total - progress.bytes_done;
    details.hidden = false;
    compactRate.hidden = rate == null;
    if (rate != null) compactRate.textContent = speed(rate);
    fields.files.textContent = finishedAt != null
      ? String(progress.files_done) : `${progress.files_done} von ${progress.files_total}`;
    fields.bytes.textContent = finishedAt != null
      ? fmtTransferBytes(progress.bytes_done)
      : `${fmtTransferBytes(progress.bytes_done)} von ${fmtTransferBytes(progress.bytes_total)}`;
    fields.rate.textContent = speed(rate);
    fields.averageRate.textContent = speed(average);
    fields.elapsed.textContent = duration(elapsed);
    const averageFile = ((finishedAt ?? lastFileAt) - startedAt) / (1000 * files);
    fields.averageFile.textContent = files > 0
      ? averageFile < 1 ? "< 1 s" : duration(averageFile) : "—";
    fields.remaining.textContent = rate > 0 && bytesLeft > 0 && average > 0
      ? duration(Math.ceil(bytesLeft / average)) : "—";
  }

  function observe(progress) {
    const now = performance.now();
    if (progress.phase !== "copy" && progress.phase !== "copy_finalize") {
      if (transfer && progress.phase !== "done" && progress.phase !== "cancelled") {
        transfer.progress = { ...transfer.progress, phase: progress.phase };
        render(now);
      }
      return;
    }
    if (!transfer) {
      if (!progress.files_total && !progress.bytes_total) return;
      const initialBytes = pausable ? progress.bytes_done : 0;
      const initialFiles = pausable ? progress.files_done : 0;
      transfer = {
        progress, startedAt: now, initialBytes, initialFiles, lastFileAt: now,
        samples: [{ time: now, bytes: progress.bytes_done }],
      };
      timer = setInterval(() => render(performance.now()), 250);
    }
    if (progress.bytes_done > transfer.samples.at(-1).bytes) {
      transfer.samples.push({ time: now, bytes: progress.bytes_done });
    }
    if (progress.files_done > transfer.progress.files_done) transfer.lastFileAt = now;
    transfer.progress = progress;
    render(now);
  }

  function finish(summary) {
    if (!transfer || !summary || summary.cancelled) {
      reset();
      return false;
    }
    clearInterval(timer);
    transfer.finishedAt = performance.now();
    transfer.progress = { ...transfer.progress, bytes_done: summary.bytes, files_done: summary.files };
    render(transfer.finishedAt);
    return !details.hidden;
  }

  function clearCompleted() {
    if (transfer?.finishedAt == null) return false;
    reset();
    return true;
  }

  return { start, observe, finish, clearCompleted };
}
