import "./workflow-wizard.css";

export default function WorkflowWizard({steps, step, onStep}) {
  return <div><nav className="studio-wizard-nav" aria-label="Character animation workflow">
    {steps.map((name,index)=><button type="button" key={name} className={"studio-wizard-step "+(index===step?"is-current":index<step?"is-done":"")} aria-current={index===step?"step":undefined} onClick={()=>onStep(index)}><span className="studio-wizard-number">{index<step?"✓":index+1}</span><span>{name}</span></button>)}
  </nav><details className="studio-wizard-guide"><summary>How to use</summary><ol><li>Create or open a character project.</li><li>Import videos, sample frames, clean and anchor, then compose sheets.</li><li>Preview & QA and build/test locally.</li><li>When ready, sign and upload through Creator Cloud. Continue the same submission in Creator Portal for C8 review.</li></ol><small>Source MP4 stays local.</small></details></div>;
}
