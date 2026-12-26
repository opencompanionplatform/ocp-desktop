const ACTIONS={check:"Recheck readiness",link:"Link this PC",reserve:"Reserve / renew 72h",suggest:"Use suggested version",qa:"Go to Preview & QA"};
export default function PublishingPreflight({rows,busy,onAction,localOnly=false}) {
  const ready=rows.filter(row=>row.ready).length;
  const total=rows.length;
  return <section className="studio-panel studio-wizard-preflight" aria-label="Publishing readiness">
    <div className="studio-panel-heading"><h2>Publishing readiness</h2><span role="status" aria-live="polite">{ready}/{total} checks ready</span></div>
    <div className="studio-wizard-progress"><i style={{width:total?ready/total*100+"%":"0%"}} /></div>
    <div className="studio-wizard-checks">{rows.map(row=><div className={"studio-wizard-check "+(row.ready?"is-ready":"is-pending")} key={row.id}><span className="studio-wizard-check-icon">{row.ready?"✓":"!"}</span><div><strong>{row.label}</strong><small>{row.detail}</small></div>{row.action&&!row.ready&&(!localOnly||row.action!=="qa")&&<button type="button" className="studio-button studio-wizard-action" disabled={Boolean(busy)} onClick={()=>onAction(row.action)}>{ACTIONS[row.action]}</button>}</div>)}</div>
    <div className="studio-actions"><button type="button" className="studio-button" disabled={Boolean(busy)} onClick={()=>onAction("check")}>{busy?"Checking…":"Recheck readiness"}</button><span className="studio-note">Local authoring and build remain available offline. Pricing and current Trust endorsement are checked by Creator Cloud / C8 before publication.</span></div>
  </section>;
}
