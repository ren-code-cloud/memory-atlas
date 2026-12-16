/**
 * Read-only inspection helpers for reconstructed topic knowledge.
 * Shared by validation scripts so claim enumeration never drifts from the
 * artifact builder's definition of "claim".
 */
import type { TopicKnowledge, TopicKnowledgeClaim } from '../ports';

export function allTopicKnowledgeClaims(knowledge: TopicKnowledge): TopicKnowledgeClaim[] {
  return [
    knowledge.intent,
    ...knowledge.context,
    ...(knowledge.problem === undefined ? [] : [knowledge.problem]),
    ...(knowledge.rootCause === undefined ? [] : [knowledge.rootCause]),
    ...knowledge.requirements,
    ...knowledge.constraints,
    ...knowledge.investigation,
    ...knowledge.findings,
    ...knowledge.implementation,
    ...knowledge.validation,
    ...knowledge.lessons,
    ...knowledge.reusableKnowledge,
    ...knowledge.unresolved,
  ];
}

export function allTopicEvidenceRecordIds(knowledge: TopicKnowledge): string[] {
  return [
    ...allTopicKnowledgeClaims(knowledge).flatMap((claim) => claim.evidenceRecordIds),
    ...knowledge.optionsConsidered.flatMap((option) => option.evidenceRecordIds),
    ...knowledge.decisions.flatMap((decision) => decision.evidenceRecordIds),
    ...knowledge.outcomes.flatMap((outcome) => outcome.evidenceRecordIds),
  ];
}
