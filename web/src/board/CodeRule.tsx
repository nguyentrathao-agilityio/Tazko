import { api } from '@/http'
import { t } from '@/i18n'
import { useLoad } from '@/ui/useLoad'
import type { BoardData } from '@/board/types'

export function CodeRule({ board, base, run }: { board: BoardData; base: string; run: (fn: () => Promise<unknown>) => Promise<boolean> }) {
  const path = `${base}/code-rule`
  const { data, reload } = useLoad(() => api<{ merged_list_id: number | null }>('GET', path), path)
  if (!data) return null
  const save = (value: string) => void run(() => api('PUT', path, { merged_list_id: value ? Number(value) : null })).then(reload)
  return (
    <>
      <p className="hint" style={{ marginTop: 0 }}>
        {t('codeRule.lead')}
      </p>
      <div className="field">
        <label htmlFor="code-merged">{t('codeRule.merged')}</label>
        <select id="code-merged" value={data.merged_list_id ?? ''} onChange={(e) => save(e.target.value)} style={{ width: '100%' }}>
          <option value="">{t('codeRule.stay')}</option>
          {data.merged_list_id && !board.lists.some((l) => l.id === data.merged_list_id) && <option value={data.merged_list_id}>{t('codeRule.archived')}</option>}
          {board.lists.map((l) => (
            <option key={l.id} value={l.id}>
              {l.title}
            </option>
          ))}
        </select>
      </div>
      <p className="hint">{t('codeRule.how')}</p>
    </>
  )
}
