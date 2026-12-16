import type { ButtonHTMLAttributes, ReactNode } from 'react';
import styles from './Button.module.css';

interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: 'solid' | 'ghost' | 'quiet';
  children: ReactNode;
}

export function Button({ variant = 'ghost', type = 'button', children, ...rest }: ButtonProps) {
  return (
    <button type={type} className={styles[variant]} {...rest}>
      {children}
    </button>
  );
}
