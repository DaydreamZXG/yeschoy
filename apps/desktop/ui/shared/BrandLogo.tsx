import brandLogo from "../assets/brand/yecai-logo.png";

interface Props {
  className?: string;
}

/** 品牌徽标：深海蓝底上一株两叶嫩芽，叶和茎拼成首字母 Y。 */
export function BrandLogo({ className }: Props) {
  return <img className={className} src={brandLogo} alt="" draggable={false} />;
}
