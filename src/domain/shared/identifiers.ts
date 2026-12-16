/** Domain identifiers remain opaque to infrastructure-specific generation strategies. */

export type ProjectId = string;
export type FeatureId = string;
export type SessionId = string;
export type RawRecordId = string;
export type MemoryId = string;
export type MemorySourceId = string;
export type RelationshipId = string;

/** UTC ISO-8601 timestamp, e.g. "2026-08-23T14:30:00.000Z". */
export type IsoTimestamp = string;

export const MEMORY_ATLAS_DOMAIN_VERSION = 'phase-2';
