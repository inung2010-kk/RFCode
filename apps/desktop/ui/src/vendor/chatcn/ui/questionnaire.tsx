// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
export interface QuestionPreview { handle: string; prompt: string; choices?: readonly string[] | null }
export interface QuestionnaireProps { questions?: readonly QuestionPreview[] | null; onReview?: () => void }
export function Questionnaire({ questions, onReview }: QuestionnaireProps) {
  if (!questions?.length) return null;
  return <section data-slot="questionnaire">
    {questions.map(question => <div key={question.handle}><p>{question.prompt}</p>
      {question.choices?.length ? <ul>{question.choices.map((choice, i) => <li key={i}>{choice}</li>)}</ul> : null}
    </div>)}
    <button type="button" className="rf-button" disabled={!onReview} onClick={onReview}>Review…</button>
  </section>;
}

