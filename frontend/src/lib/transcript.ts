import type { Turn } from "./api";

export interface TranscriptEntry {
  id: string;
  speakerId: string;
  speakerName: string;
  text: string;
  startedAt: string;
  interrupted: boolean;
  seq?: number;
}

export interface PartialTranscriptEntry {
  speakerId: string;
  speakerName: string;
  text: string;
  seq: number;
  updatedAt: string;
}

export interface TranscriptState {
  finals: TranscriptEntry[];
  partials: Record<string, PartialTranscriptEntry>;
  lastPartialSeqBySpeaker: Record<string, number>;
}

export function createInitialTranscriptState(): TranscriptState {
  return {
    finals: [],
    partials: {},
    lastPartialSeqBySpeaker: {},
  };
}

export function resolveSpeakerName(
  speakerId: string | null | undefined,
  speakerNames: ReadonlyMap<string, string>,
  fallbackName?: string,
): string {
  if (!speakerId || speakerId === "aura") {
    return "AURA";
  }
  const resolved = speakerNames.get(speakerId);
  if (resolved && resolved.trim().length > 0) {
    return resolved;
  }
  if (fallbackName && fallbackName.trim().length > 0) {
    return fallbackName;
  }
  return speakerId;
}

export function hydrateTranscript(
  state: TranscriptState,
  turns: Turn[],
  speakerNames: ReadonlyMap<string, string> = new Map(),
): TranscriptState {
  const seenIds = new Set<string>();
  const merged: TranscriptEntry[] = [];

  const sortedTurns = [...turns].sort((a, b) => a.seq - b.seq);
  for (const turn of sortedTurns) {
    if (seenIds.has(turn.id)) continue;
    seenIds.add(turn.id);
    const speakerId = turn.speaker_id ?? "aura";
    merged.push({
      id: turn.id,
      speakerId,
      speakerName: resolveSpeakerName(
        speakerId,
        speakerNames,
        turn.speaker_name,
      ),
      text: turn.text,
      startedAt: turn.started_at,
      interrupted: turn.interrupted,
      seq: turn.seq,
    });
  }

  for (const existing of state.finals) {
    if (seenIds.has(existing.id)) continue;
    seenIds.add(existing.id);
    merged.push({
      ...existing,
      speakerName: resolveSpeakerName(
        existing.speakerId,
        speakerNames,
        existing.speakerName,
      ),
    });
  }

  return {
    ...state,
    finals: merged,
  };
}

export function applyTranscriptPartial(
  state: TranscriptState,
  event: {
    seq: number;
    speakerId: string;
    text: string;
    ts?: string;
  },
  speakerNames: ReadonlyMap<string, string>,
): TranscriptState {
  const lastSeq = state.lastPartialSeqBySpeaker[event.speakerId];
  if (lastSeq !== undefined && event.seq <= lastSeq) {
    return state;
  }

  const nextLastSeq = {
    ...state.lastPartialSeqBySpeaker,
    [event.speakerId]: event.seq,
  };

  const trimmed = event.text.trim();
  const nextPartials = { ...state.partials };

  if (trimmed.length === 0) {
    delete nextPartials[event.speakerId];
  } else {
    nextPartials[event.speakerId] = {
      speakerId: event.speakerId,
      speakerName: resolveSpeakerName(event.speakerId, speakerNames),
      text: event.text,
      seq: event.seq,
      updatedAt: event.ts ?? new Date().toISOString(),
    };
  }

  return {
    ...state,
    partials: nextPartials,
    lastPartialSeqBySpeaker: nextLastSeq,
  };
}

export function applyTranscriptFinal(
  state: TranscriptState,
  event: {
    turnId: string;
    speakerId: string;
    text: string;
    seq: number;
    ts: string;
  },
  speakerNames: ReadonlyMap<string, string>,
): TranscriptState {
  const prevSeq = state.lastPartialSeqBySpeaker[event.speakerId];
  const nextLastSeq = {
    ...state.lastPartialSeqBySpeaker,
    [event.speakerId]:
      prevSeq === undefined ? event.seq : Math.max(prevSeq, event.seq),
  };

  const nextPartials = { ...state.partials };
  delete nextPartials[event.speakerId];

  if (state.finals.some((entry) => entry.id === event.turnId)) {
    return {
      ...state,
      partials: nextPartials,
      lastPartialSeqBySpeaker: nextLastSeq,
    };
  }

  const trimmed = event.text.trim();
  if (trimmed.length === 0) {
    return {
      ...state,
      partials: nextPartials,
      lastPartialSeqBySpeaker: nextLastSeq,
    };
  }

  const entry: TranscriptEntry = {
    id: event.turnId,
    speakerId: event.speakerId,
    speakerName: resolveSpeakerName(event.speakerId, speakerNames),
    text: event.text,
    startedAt: event.ts,
    interrupted: false,
  };

  return {
    finals: [...state.finals, entry],
    partials: nextPartials,
    lastPartialSeqBySpeaker: nextLastSeq,
  };
}

export function refreshSpeakerNames(
  state: TranscriptState,
  speakerNames: ReadonlyMap<string, string>,
): TranscriptState {
  let changed = false;

  const nextFinals = state.finals.map((entry) => {
    const resolved = resolveSpeakerName(
      entry.speakerId,
      speakerNames,
      entry.speakerName,
    );
    if (resolved !== entry.speakerName) {
      changed = true;
      return { ...entry, speakerName: resolved };
    }
    return entry;
  });

  const nextPartials: Record<string, PartialTranscriptEntry> = {};
  for (const [speakerId, partial] of Object.entries(state.partials)) {
    const resolved = resolveSpeakerName(
      speakerId,
      speakerNames,
      partial.speakerName,
    );
    if (resolved !== partial.speakerName) {
      changed = true;
      nextPartials[speakerId] = { ...partial, speakerName: resolved };
    } else {
      nextPartials[speakerId] = partial;
    }
  }

  if (!changed) return state;

  return {
    ...state,
    finals: nextFinals,
    partials: nextPartials,
  };
}
