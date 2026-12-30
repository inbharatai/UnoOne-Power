import type { Assessment, LocalChoice, LocalModelReport } from '../components/localModelLane';

// Resolve native display references within one snapshot. No sorting, filling
// missing slots, or deriving qualification from context, size, or smoke.
export function modelChoices(snapshot: Pick<Assessment, 'local_models' | 'local_choices'> | null) {
  const cards: { choice: LocalChoice; report: LocalModelReport }[] = [];
  const choices = snapshot?.local_choices;
  if (!Array.isArray(choices) || choices.length > 2) return cards;
  for (const choice of choices) {
    if (!choice?.id || !/^[a-f0-9]{64}$/.test(choice.sha256)) continue;
    const matches = snapshot?.local_models?.filter(r =>
      r.id === choice.id && r.expected_sha256?.toLowerCase() === choice.sha256);
    if (matches?.length !== 1) continue;
    const report = matches[0];
    if (!report.present || !report.hash_verified ||
        !['RECOMMENDED', 'ALLOWED_WITH_LIMITS'].includes(report.outcome)) continue;
    const signed = choice.evidence === 'QUALIFIED' || choice.evidence === 'QUALIFIED_WITH_LIMITS';
    if (signed !== (report.state === 'QUALIFIED')) continue;
    if (!signed && choice.evidence !== (report.state === 'WORKS_HERE'
      ? 'WORKS_HERE_NOT_QUALIFIED' : 'FITS_UNTESTED_NOT_QUALIFIED')) continue;
    if (choice.role !== 'LIGHTER_FOOTPRINT' &&
        !(signed && (choice.role === 'QUALIFIED_FIT' || choice.role === 'LIGHTEST_AND_QUALIFIED'))) continue;
    if (cards.some(({ choice: c }) => c.sha256 === choice.sha256 || c.id === choice.id ||
        c.role === choice.role || c.role === 'LIGHTEST_AND_QUALIFIED' || choice.role === 'LIGHTEST_AND_QUALIFIED')) continue;
    cards.push({ choice, report });
  }
  return cards;
}
