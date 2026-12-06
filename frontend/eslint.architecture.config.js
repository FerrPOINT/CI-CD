import { reactArchitecture } from '@pdlc/ui/tooling/eslint-architecture'
import { parser } from 'typescript-eslint'

export default reactArchitecture({
  parser,
  compositionFiles: ['src/app/router.tsx'],
  featureDisallowsWidgets: true,
})
