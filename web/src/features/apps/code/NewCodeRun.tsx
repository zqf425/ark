import { useState } from 'react'
import { describeError } from '../../../shared/api/error-describe'
import { useMounted } from '../../../shared/api/use-mounted'
import { useI18n } from '../../../shared/i18n'
import { Button, Icon } from '../../../shared/ui'
import { CheckField, Field } from '../../../shared/ui/Field'
import { pickWorkspaceFolder, useWorkspaceView, validateWorkspace } from '../../workspace'

type Props = {
  intake: string
  busy: boolean
  cancel: () => void
  start: (workspace: string, command: string) => Promise<void>
}

export function NewCodeRun({ intake, busy, cancel, start }: Props): JSX.Element {
  const { t } = useI18n()
  const mounted = useMounted()
  const workspace = useWorkspaceView()
  const [chosen, setChosen] = useState<string>()
  const [command, setCommand] = useState('')
  const [checking, setChecking] = useState(false)
  const [error, setError] = useState('')
  const [consent, setConsent] = useState('')
  const path = chosen ?? workspace?.active?.path ?? ''
  const choices = new Set([workspace?.active?.path, ...(workspace?.recent.map((item) => item.path) ?? [])])
  const locked = checking || busy
  const valid = !!command.trim() && !/[\r\n\u0000\u2028\u2029\u202a-\u202e\u2066-\u2069]/.test(command)
    && [...command].length <= 512
  const accepted = !!path.trim() && consent === path && valid

  function choose(value: string) {
    setError('')
    setConsent('')
    setChosen(value)
  }

  async function browse() {
    setChecking(true)
    try {
      const folder = await pickWorkspaceFolder()
      if (folder.path && mounted.current) choose(folder.path)
    } catch (reason) {
      if (mounted.current) setError(describeError(reason, t))
    } finally {
      if (mounted.current) setChecking(false)
    }
  }

  async function submit() {
    if (!accepted || locked) return
    setChecking(true)
    setError('')
    try {
      const result = await validateWorkspace(path.trim())
      if (!mounted.current) return
      if (!result.ok || !result.path) return setError(t('codeRun.validateFailed'))
      // Never turn agreement for a user-entered alias into approval for a different root.
      if (result.path !== path) {
        choose(result.path)
        return setError(t('codeRun.normalized'))
      }
      await start(result.path, command)
    } catch (reason) {
      if (mounted.current) setError(describeError(reason, t))
    } finally {
      if (mounted.current) setChecking(false)
    }
  }

  return (
    <>
      <div className="code-run__body">
        <div>
          <strong>{t('codeRun.intake')}</strong>
          <pre className="code-run__intake">{intake}</pre>
        </div>
        <Field label={t('codeRun.project')} htmlFor="code-project">
          <div className="code-run__row">
            <input id="code-project" className="ark-field__input" type="text" list="code-projects"
              autoComplete="off" value={path} disabled={locked} onChange={(event) => choose(event.target.value)}
              placeholder={t('codeRun.projectHint')} />
            <datalist id="code-projects">
              {Array.from(choices).map((option) => option && <option key={option} value={option} />)}
            </datalist>
            <Button size="sm" disabled={locked} onClick={() => void browse()}>
              <Icon name="folder" size={14} />{t('codeRun.folder')}
            </Button>
          </div>
        </Field>
        <Field label={t('codeRun.command')} htmlFor="code-test-command">
          <input id="code-test-command" className="ark-field__input" value={command} disabled={locked}
            autoComplete="off" spellCheck={false} placeholder={t('codeRun.commandHint')}
            onPaste={(event) => {
              if (/[\r\n]/.test(event.clipboardData.getData('text'))) {
                event.preventDefault()
                setConsent('')
                setError(t('codeRun.commandInvalid'))
              }
            }}
            onChange={(event) => {
              setConsent('')
              setError('')
              setCommand(event.target.value)
            }} />
          {command && !valid && <span role="alert">{t('codeRun.commandInvalid')}</span>}
        </Field>
        <p className="code-run__warning">{t('codeRun.access')}</p>
        <CheckField label={t('codeRun.trust')} checked={accepted} disabled={!valid || !path.trim() || locked}
          onChange={(checked) => setConsent(checked ? path : '')} />
        {error && <p role="alert">{error}</p>}
      </div>
      <div className="code-run__footer">
        <Button size="sm" variant="ghost" disabled={locked} onClick={cancel}>{t('common.cancel')}</Button>
        <Button size="sm" variant="primary" disabled={!accepted || locked} onClick={() => void submit()}>
          {t(locked ? 'common.working' : 'codeRun.start')}
        </Button>
      </div>
    </>
  )
}
