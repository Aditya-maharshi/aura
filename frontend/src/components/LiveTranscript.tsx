"use client";

import { useEffect, useRef } from "react";
import type { TranscriptState } from "@/lib/transcript";

interface LiveTranscriptProps {
  transcript: TranscriptState;
  loading?: boolean;
  error?: string | null;
  onRetryHydrate?: () => void;
}

function formatTime(iso: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return "";
  return date.toLocaleTimeString([], {
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

export function LiveTranscript({
  transcript,
  loading = false,
  error = null,
  onRetryHydrate,
}: LiveTranscriptProps) {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const partialList = Object.values(transcript.partials).sort(
    (a, b) => a.seq - b.seq,
  );

  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
  }, [transcript.finals.length, partialList.length]);

  const isEmpty = transcript.finals.length === 0 && partialList.length === 0;

  return (
    <section
      className="flex flex-col rounded-2xl border border-white/10 bg-[#151A24] p-5"
      aria-label="Live transcript"
    >
      <div className="mb-3 flex items-center justify-between gap-2">
        <h2 className="text-sm font-medium text-[#F5F7FA]/85">
          Live transcript
        </h2>
        <span className="text-xs text-[#F5F7FA]/55">
          {loading
            ? "Syncing history..."
            : `${transcript.finals.length} ${
                transcript.finals.length === 1 ? "turn" : "turns"
              }`}
        </span>
      </div>

      {error && (
        <div
          role="alert"
          className="mb-3 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-red-500/40 bg-red-500/10 px-3 py-2 text-xs text-red-200"
        >
          <span>{error}</span>
          {onRetryHydrate && (
            <button
              type="button"
              onClick={onRetryHydrate}
              className="rounded-md border border-red-300/30 px-2.5 py-1 font-medium text-red-100 hover:bg-red-500/20"
            >
              Retry
            </button>
          )}
        </div>
      )}

      <div
        ref={scrollRef}
        className="flex max-h-80 min-h-40 flex-col gap-2.5 overflow-y-auto rounded-xl border border-white/10 bg-[#090B10]/70 p-3.5"
      >
        {loading && isEmpty ? (
          <p className="text-sm text-[#F5F7FA]/60">Loading transcript...</p>
        ) : isEmpty ? (
          <p className="text-sm text-[#F5F7FA]/55">
            Speak in the room to see live transcription here. Say &ldquo;Aura&rdquo;
            or click Ask AURA for an AI response.
          </p>
        ) : (
          <>
            {transcript.finals.map((entry) => {
              const isAi = entry.speakerId === "aura";
              const timeLabel = formatTime(entry.startedAt);
              return (
                <div
                  key={entry.id}
                  className={`rounded-xl border px-3.5 py-2.5 ${
                    isAi
                      ? "border-[#9878FF]/40 bg-[#9878FF]/10"
                      : "border-white/10 bg-[#151A24]/80"
                  }`}
                >
                  <div className="mb-1 flex flex-wrap items-center justify-between gap-2">
                    <span
                      className={`text-xs font-semibold ${
                        isAi ? "text-[#9878FF]" : "text-[#46C9F5]"
                      }`}
                    >
                      {entry.speakerName}
                    </span>
                    <div className="flex items-center gap-2">
                      {entry.interrupted && (
                        <span className="rounded-full bg-[#9878FF]/20 px-2 py-0.5 text-[10px] font-medium text-[#C6B5FF]">
                          Interrupted
                        </span>
                      )}
                      {timeLabel && (
                        <span className="text-[11px] text-[#F5F7FA]/45">
                          {timeLabel}
                        </span>
                      )}
                    </div>
                  </div>
                  <p className="text-sm leading-relaxed text-[#F5F7FA]">
                    {entry.text}
                  </p>
                </div>
              );
            })}

            {partialList.map((partial) => {
              const isAi = partial.speakerId === "aura";
              return (
                <div
                  key={`partial-${partial.speakerId}`}
                  className={`rounded-xl border border-dashed px-3.5 py-2.5 ${
                    isAi
                      ? "border-[#9878FF]/50 bg-[#9878FF]/10"
                      : "border-[#46C9F5]/45 bg-[#46C9F5]/5"
                  }`}
                >
                  <div className="mb-1 flex items-center justify-between gap-2">
                    <span
                      className={`text-xs font-semibold ${
                        isAi ? "text-[#9878FF]" : "text-[#46C9F5]"
                      }`}
                    >
                      {partial.speakerName}
                    </span>
                    <span className="text-[10px] uppercase tracking-wider text-[#F5F7FA]/55">
                      Live
                    </span>
                  </div>
                  <p className="text-sm leading-relaxed text-[#F5F7FA]/85">
                    {partial.text}
                  </p>
                </div>
              );
            })}
          </>
        )}
      </div>
    </section>
  );
}
