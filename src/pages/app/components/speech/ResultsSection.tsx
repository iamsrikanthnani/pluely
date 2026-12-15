import { ChatConversation } from "@/types";
import { Markdown, Switch, CopyButton } from "@/components";
import { BotIcon, HeadphonesIcon, HistoryIcon, Loader2, SparklesIcon } from "lucide-react";
import { useState } from "react";
import { cn } from "@/lib/utils";

type Props = {
  lastTranscription: string;
  lastAIResponse: string;
  isAIProcessing: boolean;
  conversation: ChatConversation;
  conversationMode: boolean;
  setConversationMode: (mode: boolean) => void;
};

type Exchange = { id: string; heard: string; answer: string };

/** The finished question/answer pairs before the one on screen, newest first. */
function earlierExchanges(conversation: ChatConversation, current: string, count: number): Exchange[] {
  const msgs = [...conversation.messages].sort((a, b) => a.timestamp - b.timestamp);
  const all: Exchange[] = [];
  for (const m of msgs) {
    if (m.role === "user") all.push({ id: m.id, heard: m.content, answer: "" });
    else if (m.role === "assistant" && all.length && !all[all.length - 1].answer) all[all.length - 1].answer = m.content;
  }
  // The newest pair is the one already shown above; do not repeat it.
  const last = all[all.length - 1];
  if (last && (last.heard === current || !last.answer)) all.pop();
  return all.slice(-count).reverse();
}

export const ResultsSection = ({
  lastTranscription,
  lastAIResponse,
  isAIProcessing,
  conversation,
  conversationMode,
  setConversationMode,
}: Props) => {
  const hasResponse = lastAIResponse || isAIProcessing;
  const hasHistory = conversation.messages.length > 2;
  const [showLast, setShowLast] = useState(false);
  const earlier = earlierExchanges(conversation, lastTranscription, 2);

  if (!hasResponse && !lastTranscription) {
    return null;
  }

  const isMac = navigator.platform.toLowerCase().includes("mac");
  const modKey = isMac ? "⌘" : "Ctrl";

  return (
    <div className="rounded-lg border border-border/50 bg-muted/20 p-3 space-y-3">
      {/* Header with toggle */}
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-1.5">
          <SparklesIcon className="w-3.5 h-3.5 text-primary" />
          <h4 className="text-xs font-medium">
            {conversationMode ? "Conversation" : "AI Response"}
          </h4>
        </div>
        <div className="flex items-center gap-2 select-none">
          {earlier.length > 0 && (
            <button
              type="button"
              onClick={() => setShowLast((v) => !v)}
              className={cn(
                "flex items-center gap-1 rounded border px-1.5 py-0.5 text-[10px] transition-colors",
                showLast ? "bg-primary text-primary-foreground border-primary" : "text-muted-foreground hover:bg-muted"
              )}
              title="Show the last 2 exchanges before this one"
            >
              <HistoryIcon className="h-3 w-3" />
              Last {earlier.length}
            </button>
          )}
          <span className="text-[9px] text-muted-foreground/50 bg-muted/50 px-1 rounded">
            {modKey}+K
          </span>
          <Switch
            checked={conversationMode}
            onCheckedChange={setConversationMode}
            className="scale-75"
          />
          {lastAIResponse && <CopyButton content={lastAIResponse} />}
        </div>
      </div>

      {/* The last 2 finished exchanges (opt-in, so the live answer stays uncluttered) */}
      {showLast && earlier.length > 0 && (
        <div className="space-y-2 rounded-md border border-dashed p-2 max-h-56 overflow-y-auto">
          {earlier.map((ex) => (
            <div key={ex.id} className="space-y-1">
              <p className="text-[11px] text-muted-foreground">
                <span className="font-semibold">System:</span> {ex.heard}
              </p>
              <div className="prose prose-sm max-w-none dark:prose-invert text-[12px]">
                <Markdown>{ex.answer}</Markdown>
              </div>
            </div>
          ))}
        </div>
      )}

      {/* RESPONSE MODE: System as text, then AI response */}
      {!conversationMode && (
        <div className="space-y-2">
          {/* System Input - Just text with bold label */}
          {lastTranscription && (
            <p className="text-[11px] text-muted-foreground">
              <span className="font-semibold">System:</span> {lastTranscription}
            </p>
          )}

          {/* AI Response */}
          {hasResponse && (
            <div>
              {isAIProcessing && !lastAIResponse ? (
                <div className="flex items-center gap-2 py-2">
                  <Loader2 className="h-4 w-4 animate-spin text-primary" />
                  <span className="text-xs text-muted-foreground">
                    Generating response...
                  </span>
                </div>
              ) : (
                <div className="prose prose-sm max-w-none dark:prose-invert">
                  <Markdown>{lastAIResponse}</Markdown>
                  {isAIProcessing && (
                    <span className="inline-block w-2 h-4 bg-primary animate-pulse ml-1 align-middle" />
                  )}
                </div>
              )}
            </div>
          )}
        </div>
      )}

      {/* CONVERSATION MODE: AI on top, then System, then history */}
      {conversationMode && (
        <div className="space-y-2">
          {/* AI Response - First (on top) */}
          {hasResponse && (
            <div className="rounded-md bg-background/50 p-2.5">
              <div className="flex items-center gap-1.5 mb-1">
                <BotIcon className="h-3 w-3 text-muted-foreground" />
                <span className="text-[9px] font-medium text-muted-foreground uppercase tracking-wide">
                  AI
                </span>
              </div>
              {isAIProcessing && !lastAIResponse ? (
                <div className="flex items-center gap-2">
                  <Loader2 className="h-3.5 w-3.5 animate-spin text-muted-foreground" />
                  <span className="text-[10px] text-muted-foreground">
                    Generating...
                  </span>
                </div>
              ) : (
                <div className="prose prose-sm max-w-none dark:prose-invert text-sm">
                  <Markdown>{lastAIResponse}</Markdown>
                  {isAIProcessing && (
                    <span className="inline-block w-2 h-4 bg-primary animate-pulse ml-1 align-middle" />
                  )}
                </div>
              )}
            </div>
          )}

          {/* System Input - Second */}
          {lastTranscription && (
            <div className="rounded-md border-l-2 border-primary/50 bg-primary/5 p-2.5">
              <div className="flex items-center gap-1.5 mb-1">
                <HeadphonesIcon className="h-3 w-3 text-primary" />
                <span className="text-[9px] font-medium text-primary uppercase tracking-wide">
                  System
                </span>
              </div>
              <p className="text-sm">{lastTranscription}</p>
            </div>
          )}

          {/* Previous Messages */}
          {hasHistory && (
            <div className="space-y-2 pt-2 border-t border-border/50">
              <p className="text-[9px] text-muted-foreground uppercase tracking-wide">
                Previous
              </p>
              <div className="space-y-1.5 max-h-40 overflow-y-auto">
                {conversation.messages
                  .slice(2)
                  .sort((a, b) => b.timestamp - a.timestamp)
                  .map((message, index) => (
                    <div
                      key={message.id || index}
                      className={cn(
                        "p-2 rounded-md text-[11px]",
                        message.role === "user"
                          ? "bg-primary/5 border-l-2 border-primary/30"
                          : "bg-background/50"
                      )}
                    >
                      <span className="text-[8px] font-medium text-muted-foreground uppercase">
                        {message.role === "user" ? "System" : "AI"}
                      </span>
                      <div className="text-muted-foreground leading-relaxed mt-0.5">
                        <Markdown>{message.content}</Markdown>
                      </div>
                    </div>
                  ))}
              </div>
            </div>
          )}
        </div>
      )}
    </div>
  );
};
