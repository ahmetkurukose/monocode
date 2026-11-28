export type UnifiedLineKind = "add" | "del" | "context" | "hunk";

export type UnifiedLine = {
  kind: UnifiedLineKind;
  text: string;
  oldNumber: number | null;
  newNumber: number | null;
  /** Document position in the current file, used for hunk stage/revert. */
  pos?: number;
};
