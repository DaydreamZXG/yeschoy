import brandLogo from "../assets/brand/yecai-logo.png";

interface Props {
  className?: string;
}

/** 品牌徽标：深海蓝底 + 极简白身翠叶小菜芽。 */
export function BrandLogo({ className }: Props) {
  return <img className={className} src={brandLogo} alt="" draggable={false} />;
}
