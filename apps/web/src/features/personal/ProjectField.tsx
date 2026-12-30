import { useId } from 'react';
import { useProjectsQuery } from './queries';
import styles from './personal.module.css';

export function readable(value: string) {
  return value.charAt(0).toUpperCase() + value.slice(1).replace(/_/g, ' ');
}

interface Props {
  value: string;
  onChange: (value: string) => void;
  search?: boolean;
  disabled?: boolean;
}

export function ProjectField({ value, onChange, search, disabled }: Props) {
  const projects = useProjectsQuery(!disabled);
  const id = useId();
  return (
    <label>
      {search ? 'Project' : 'Project (optional)'}
      <input
        name="projectId"
        className={styles.input}
        list={id}
        value={value}
        disabled={disabled}
        placeholder={search ? 'All projects' : 'Workspace'}
        onChange={(event) => onChange(event.target.value)}
      />
      <datalist id={id}>
        {projects.data?.items.map((project) => (
          <option key={project.projectId} value={project.projectId}>
            {project.displayName}
          </option>
        ))}
      </datalist>
    </label>
  );
}
