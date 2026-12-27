"use client";

import { useCallback, useEffect, useRef, useState } from "react";
import {
  getSessionSummary,
  getSessionTranscript,
  retrySessionSummary,
  Room,
  SessionSummary,
  Turn,
} from "@/lib/api";
import { StatusBar } from "./StatusBar";

interface SessionSummaryViewProps {
  room: Room;
  sessionId: string;
  onBackToLobby: () => void;
}

const POLL_INTERVAL_MS = 1500;
const MAX_POLL_ATTEMPTS = 40;

function formatTimestamp(iso: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso;
  return date.toLocaleTimeString([], {
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

export function SessionSummaryView({
  room,
  sessionId,
  onBackToLobby,
}: SessionSummaryViewProps) {
  const [summary, setSummary] = useState<SessionSummary | null>(null);
  const [summaryLoading, setSummaryLoading] = useState(true);
  const [summaryError, setSummaryError] = useState<string | null>(null);
  const [retrying, setRetrying] = useState(false);
  const [pollTimedOut, setPollTimedOut] = useState(false);

  const [turns, setTurns] = useState<Turn[]>([]);
  const [transcriptLoading, setTranscriptLoading] = useState(true);
  const [transcriptError, setTranscriptError] = useState<string | null>(null);

  const pollTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const summaryAbortRef = useRef<AbortController | null>(null);
  const transcriptAbortRef = useRef<AbortController | null>(null);
  const retryAbortRef = useRef<AbortController | null>(null);

  const clearPollTimer = useCallback(() => {
    if (pollTimerRef.current !== null) {
      clearTimeout(pollTimerRef.current);
      pollTimerRef.current = null;
    }
  }, []);

  const loadTranscript = useCallback(
    async (withLoading = true) => {
      transcriptAbortRef.current?.abort();
      const controller = new AbortController();
      transcriptAbortRef.current = controller;

      if (withLoading) {
        setTranscriptLoading(true);
        setTranscriptError(null);
      }
      try {
        const data = await getSessionTranscript(sessionId, controller.signal);
        if (!controller.signal.aborted) {
          setTurns(data);
          setTranscriptError(null);
        }
      } catch (err) {
        if (controller.signal.aborted) return;
        setTranscriptError(
          err instanceof Error
            ? err.message
            : "Failed to load saved transcript.",
        );
      } finally {
        if (!controller.signal.aborted) {
          setTranscriptLoading(false);
        }
      }
    },
    [sessionId],
  );

  const scheduleSummaryPoll = useCallback(
    (startAttempt: number) => {
      clearPollTimer();

      const scheduleNext = (attempt: number) => {
        pollTimerRef.current = setTimeout(() => {
          void (async () => {
            summaryAbortRef.current?.abort();
            const controller = new AbortController();
            summaryAbortRef.current = controller;

            try {
              const next = await getSessionSummary(
                sessionId,
                controller.signal,
              );
              if (controller.signal.aborted) return;
              setSummary(next);
              setSummaryError(null);
              setSummaryLoading(false);

              if (next.status === "pending") {
                if (attempt + 1 >= MAX_POLL_ATTEMPTS) {
                  setPollTimedOut(true);
                  return;
                }
                scheduleNext(attempt + 1);
              }
            } catch (err) {
              if (controller.signal.aborted) return;
              setSummaryLoading(false);
              setSummaryError(
                err instanceof Error
                  ? err.message
                  : "Failed to load session summary.",
              );
            }
          })();
        }, POLL_INTERVAL_MS);
      };

      scheduleNext(startAttempt);
    },
    [clearPollTimer, sessionId],
  );

  const refreshSummary = useCallback(async () => {
    clearPollTimer();
    summaryAbortRef.current?.abort();
    const controller = new AbortController();
    summaryAbortRef.current = controller;

    setPollTimedOut(false);
    setSummaryLoading(true);
    setSummaryError(null);

    try {
      const next = await getSessionSummary(sessionId, controller.signal);
      if (controller.signal.aborted) return;
      setSummary(next);
      setSummaryLoading(false);

      if (next.status === "pending") {
        scheduleSummaryPoll(1);
      }
    } catch (err) {
      if (controller.signal.aborted) return;
      setSummaryLoading(false);
      setSummaryError(
        err instanceof Error ? err.message : "Failed to load session summary.",
      );
    }
  }, [clearPollTimer, scheduleSummaryPoll, sessionId]);

  useEffect(() => {
    let active = true;
    const summaryController = new AbortController();
    const transcriptController = new AbortController();
    summaryAbortRef.current = summaryController;
    transcriptAbortRef.current = transcriptController;

    async function loadInitialSummary() {
      try {
        const next = await getSessionSummary(
          sessionId,
          summaryController.signal,
        );
        if (!active || summaryController.signal.aborted) return;
        setSummary(next);
        setSummaryError(null);
        setSummaryLoading(false);

        if (next.status === "pending") {
          scheduleSummaryPoll(1);
        }
      } catch (err) {
        if (!active || summaryController.signal.aborted) return;
        setSummaryLoading(false);
        setSummaryError(
          err instanceof Error
            ? err.message
            : "Failed to load session summary.",
        );
      }
    }

    async function loadInitialTranscript() {
      try {
        const data = await getSessionTranscript(
          sessionId,
          transcriptController.signal,
        );
        if (!active || transcriptController.signal.aborted) return;
        setTurns(data);
        setTranscriptError(null);
      } catch (err) {
        if (!active || transcriptController.signal.aborted) return;
        setTranscriptError(
          err instanceof Error
            ? err.message
            : "Failed to load saved transcript.",
        );
      } finally {
        if (active && !transcriptController.signal.aborted) {
          setTranscriptLoading(false);
        }
      }
    }

    void loadInitialSummary();
    void loadInitialTranscript();

    return () => {
      active = false;
      clearPollTimer();
      summaryController.abort();
      transcriptController.abort();
      retryAbortRef.current?.abort();
    };
  }, [clearPollTimer, scheduleSummaryPoll, sessionId]);

  const handleRetrySummary = async () => {
    if (retrying) return;
    clearPollTimer();
    summaryAbortRef.current?.abort();
    retryAbortRef.current?.abort();

    const controller = new AbortController();
    retryAbortRef.current = controller;

    setRetrying(true);
    setSummaryError(null);
    setPollTimedOut(false);

    try {
      const next = await retrySessionSummary(sessionId, controller.signal);
      if (controller.signal.aborted) return;
      setSummary(next);
      if (next.status === "pending") {
        scheduleSummaryPoll(1);
      }
    } catch (err) {
      if (controller.signal.aborted) return;
      setSummaryError(
        err instanceof Error ? err.message : "Failed to retry summary.",
      );
    } finally {
      if (!controller.signal.aborted) {
        setRetrying(false);
      }
    }
  };

  return (
    <main className="mx-auto flex min-h-screen max-w-3xl flex-col gap-6 px-4 py-8">
      <header className="flex flex-col gap-4 sm:flex-row sm:items-center sm:justify-between">
        <div>
          <p className="text-xs uppercase tracking-[0.2em] text-[#9878FF]">
            Post-Call Summary
          </p>
          <h1 className="mt-1 text-2xl font-semibold">{room.name}</h1>
          <p className="mt-0.5 text-xs text-[#F5F7FA]/55">
            Session <span className="font-mono">{sessionId}</span>
          </p>
        </div>

        <button
          type="button"
          onClick={onBackToLobby}
          className="rounded-lg border border-white/15 bg-[#151A24] px-4 py-2 text-sm text-[#F5F7FA] hover:border-white/30"
        >
          Back to rooms
        </button>
      </header>

      <StatusBar
        connection="disconnected"
        micEnabled={false}
        aiState="listening"
      />

      <section className="rounded-2xl border border-white/10 bg-[#151A24] p-5">
        <div className="mb-4 flex flex-wrap items-center justify-between gap-2">
          <h2 className="text-sm font-medium text-[#F5F7FA]/90">
            Session Summary
          </h2>
          {summary && (
            <span
              className={`rounded-full px-2.5 py-0.5 text-xs font-medium capitalize ${
                summary.status === "ready"
                  ? "bg-[#46C9F5]/20 text-[#46C9F5]"
                  : summary.status === "pending"
                    ? "bg-[#9878FF]/20 text-[#C6B5FF]"
                    : "bg-red-500/20 text-red-300"
              }`}
            >
              {summary.status}
            </span>
          )}
        </div>

        {summaryError && (
          <div
            role="alert"
            className="mb-4 flex flex-wrap items-center justify-between gap-3 rounded-xl border border-red-500/40 bg-red-500/10 px-4 py-3 text-sm text-red-200"
          >
            <span>{summaryError}</span>
            <button
              type="button"
              onClick={() => void refreshSummary()}
              className="rounded-lg border border-red-300/30 px-3 py-1.5 text-xs font-medium text-red-100 hover:bg-red-500/20"
            >
              Refresh
            </button>
          </div>
        )}

        {summaryLoading && !summary ? (
          <p className="text-sm text-[#F5F7FA]/65">Loading summary...</p>
        ) : summary?.status === "pending" ? (
          <div className="flex flex-col gap-3 rounded-xl border border-[#9878FF]/30 bg-[#090B10]/60 p-4">
            <p className="text-sm text-[#F5F7FA]/85">
              {pollTimedOut
                ? "Summary generation is taking longer than expected."
                : "Generating post-call summary from the saved transcript..."}
            </p>
            {pollTimedOut && (
              <div>
                <button
                  type="button"
                  onClick={() => void refreshSummary()}
                  className="rounded-lg bg-[#9878FF] px-3.5 py-1.5 text-xs font-medium text-[#090B10]"
                >
                  Check again
                </button>
              </div>
            )}
          </div>
        ) : summary?.status === "failed" ? (
          <div className="flex flex-col gap-3 rounded-xl border border-red-500/35 bg-red-500/10 p-4">
            <p className="text-sm text-red-200">
              Summary generation failed for this session.
            </p>
            <div>
              <button
                type="button"
                onClick={() => void handleRetrySummary()}
                disabled={retrying}
                className="rounded-lg bg-[#9878FF] px-4 py-2 text-xs font-medium text-[#090B10] disabled:opacity-50"
              >
                {retrying ? "Retrying..." : "Retry summary"}
              </button>
            </div>
          </div>
        ) : summary?.status === "ready" && summary.content ? (
          <div className="grid gap-5">
            <div className="rounded-xl border border-white/10 bg-[#090B10]/60 p-4">
              <h3 className="mb-1.5 text-xs font-semibold uppercase tracking-wider text-[#46C9F5]">
                Overview
              </h3>
              <p className="text-sm leading-relaxed text-[#F5F7FA]/90">
                {summary.content.summary}
              </p>
            </div>

            <div className="grid gap-4 sm:grid-cols-2">
              <div className="rounded-xl border border-white/10 bg-[#090B10]/60 p-4">
                <h3 className="mb-2 text-xs font-semibold uppercase tracking-wider text-[#46C9F5]">
                  Topics
                </h3>
                {summary.content.topics.length === 0 ? (
                  <p className="text-xs text-[#F5F7FA]/55">
                    No topics recorded.
                  </p>
                ) : (
                  <ul className="flex flex-wrap gap-2">
                    {summary.content.topics.map((topic, idx) => (
                      <li
                        key={`${topic}-${idx}`}
                        className="rounded-full border border-[#46C9F5]/35 bg-[#46C9F5]/10 px-3 py-1 text-xs text-[#F5F7FA]"
                      >
                        {topic}
                      </li>
                    ))}
                  </ul>
                )}
              </div>

              <div className="rounded-xl border border-white/10 bg-[#090B10]/60 p-4">
                <h3 className="mb-2 text-xs font-semibold uppercase tracking-wider text-[#9878FF]">
                  Decisions
                </h3>
                {summary.content.decisions.length === 0 ? (
                  <p className="text-xs text-[#F5F7FA]/55">
                    No decisions recorded.
                  </p>
                ) : (
                  <ul className="grid gap-1.5 text-sm text-[#F5F7FA]/90">
                    {summary.content.decisions.map((decision, idx) => (
                      <li key={`${decision}-${idx}`} className="flex gap-2">
                        <span className="text-[#9878FF]">•</span>
                        <span>{decision}</span>
                      </li>
                    ))}
                  </ul>
                )}
              </div>
            </div>

            <div className="rounded-xl border border-white/10 bg-[#090B10]/60 p-4">
              <h3 className="mb-2 text-xs font-semibold uppercase tracking-wider text-[#46C9F5]">
                Action Items
              </h3>
              {summary.content.action_items.length === 0 ? (
                <p className="text-xs text-[#F5F7FA]/55">
                  No action items recorded.
                </p>
              ) : (
                <ul className="grid gap-2">
                  {summary.content.action_items.map((item, idx) => (
                    <li
                      key={`${item.task}-${idx}`}
                      className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-white/10 bg-[#151A24] px-3 py-2 text-sm"
                    >
                      <span className="text-[#F5F7FA]/90">{item.task}</span>
                      {item.owner && (
                        <span className="rounded-full bg-[#46C9F5]/15 px-2.5 py-0.5 text-xs font-medium text-[#46C9F5]">
                          {item.owner}
                        </span>
                      )}
                    </li>
                  ))}
                </ul>
              )}
            </div>
          </div>
        ) : (
          <p className="text-sm text-[#F5F7FA]/60">
            No summary available for this session yet.
          </p>
        )}
      </section>

      <section className="rounded-2xl border border-white/10 bg-[#151A24] p-5">
        <div className="mb-4 flex items-center justify-between gap-2">
          <h2 className="text-sm font-medium text-[#F5F7FA]/90">
            Saved Transcript ({turns.length})
          </h2>
          <button
            type="button"
            onClick={() => void loadTranscript()}
            disabled={transcriptLoading}
            className="text-xs text-[#46C9F5] hover:underline disabled:opacity-50"
          >
            {transcriptLoading ? "Loading..." : "Refresh"}
          </button>
        </div>

        {transcriptError && (
          <div
            role="alert"
            className="mb-3 rounded-xl border border-red-500/40 bg-red-500/10 px-4 py-3 text-sm text-red-200"
          >
            {transcriptError}
          </div>
        )}

        {transcriptLoading && turns.length === 0 ? (
          <p className="text-sm text-[#F5F7FA]/60">Loading transcript...</p>
        ) : turns.length === 0 ? (
          <p className="text-sm text-[#F5F7FA]/60">
            No transcript turns were recorded during this session.
          </p>
        ) : (
          <ul className="grid max-h-96 gap-2.5 overflow-y-auto pr-1">
            {turns.map((turn) => {
              const isAi =
                turn.speaker_id === null || turn.speaker_id === "aura";
              return (
                <li
                  key={turn.id}
                  className={`rounded-xl border px-3.5 py-2.5 ${
                    isAi
                      ? "border-[#9878FF]/40 bg-[#9878FF]/10"
                      : "border-white/10 bg-[#090B10]/60"
                  }`}
                >
                  <div className="mb-1 flex flex-wrap items-center justify-between gap-2">
                    <span
                      className={`text-xs font-semibold ${
                        isAi ? "text-[#9878FF]" : "text-[#46C9F5]"
                      }`}
                    >
                      {turn.speaker_name}
                    </span>
                    <div className="flex items-center gap-2">
                      {turn.interrupted && (
                        <span className="rounded-full bg-[#9878FF]/20 px-2 py-0.5 text-[10px] font-medium text-[#C6B5FF]">
                          Interrupted
                        </span>
                      )}
                      <span className="text-[11px] text-[#F5F7FA]/45">
                        {formatTimestamp(turn.started_at)}
                      </span>
                    </div>
                  </div>
                  <p className="text-sm leading-relaxed text-[#F5F7FA]/90">
                    {turn.text}
                  </p>
                </li>
              );
            })}
          </ul>
        )}
      </section>
    </main>
  );
}
