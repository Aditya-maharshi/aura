"use client";

export type ConnectionStatus = "disconnected" | "connecting" | "connected" | "error";
export type AiState = "listening" | "thinking" | "speaking" | "error";

interface StatusBarProps {
  connection: ConnectionStatus;
  micEnabled: boolean;
  aiState: AiState;
}

const CONNECTION_STYLES: Record<ConnectionStatus, string> = {
  disconnected: "bg-[#F5F7FA]/15 text-[#F5F7FA]/80",
  connecting: "bg-[#46C9F5]/20 text-[#46C9F5]",
  connected: "bg-[#46C9F5]/20 text-[#46C9F5]",
  error: "bg-red-500/20 text-red-300",
};

const AI_STYLES: Record<AiState, string> = {
  listening: "bg-[#9878FF]/15 text-[#C6B5FF]",
  thinking: "bg-[#9878FF]/30 text-[#E0D6FF]",
  speaking: "bg-[#9878FF] text-[#090B10] font-semibold",
  error: "bg-red-500/20 text-red-300",
};

export function StatusBar({ connection, micEnabled, aiState }: StatusBarProps) {
  return (
    <div
      className="flex flex-wrap items-center gap-2 rounded-xl border border-white/10 bg-[#151A24] px-3 py-2 text-xs"
      aria-label="Live status"
    >
      <span
        className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-1 capitalize ${CONNECTION_STYLES[connection]}`}
      >
        <span className="h-1.5 w-1.5 rounded-full bg-current" />
        Connection: {connection}
      </span>

      <span
        className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-1 ${
          micEnabled
            ? "bg-[#46C9F5]/20 text-[#46C9F5]"
            : "bg-white/10 text-[#F5F7FA]/75"
        }`}
      >
        <span className="h-1.5 w-1.5 rounded-full bg-current" />
        Mic: {micEnabled ? "on" : "muted"}
      </span>

      <span
        className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-1 capitalize ${AI_STYLES[aiState]}`}
      >
        <span className="h-1.5 w-1.5 rounded-full bg-current" />
        AURA: {aiState}
      </span>
    </div>
  );
}
